//! Experience Learning store (`experiences` table, schema v4).
//!
//! Records BOTH successes AND failures with error signatures so Sept can:
//! - Retrieve relevant past methods before starting similar tasks
//! - Detect repeated identical errors and suggest alternate strategies
//! - Promote entries through `proposed -> unverified -> tested -> verified` (never updates model weights).

use crate::rag::{cosine_similarity, decode_f32_blob, embed_local_hybrid, encode_f32_blob};
use crate::{AgentStore, MemoryResult};
use chrono::Utc;
use nine_protocol::ExperienceStatus;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExperienceInput {
    pub workspace: String,
    pub task: String,
    pub goal: String,
    #[serde(default)]
    pub initial_state: String,
    #[serde(default)]
    pub constraints: String,
    #[serde(default)]
    pub selected_tools: Vec<String>,
    #[serde(default)]
    pub applied_method: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub root_cause: String,
    #[serde(default)]
    pub fix: String,
    #[serde(default)]
    pub verification: String,
    #[serde(default)]
    pub result: String,
    #[serde(default)]
    pub execution_time_ms: i64,
    #[serde(default)]
    pub token_usage: i64,
    #[serde(default)]
    pub user_feedback: String,
    #[serde(default = "default_reusability")]
    pub reusability: f32,
    #[serde(default)]
    pub status: ExperienceStatus,
}

fn default_reusability() -> f32 {
    0.5
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExperienceRecord {
    pub id: i64,
    pub workspace: String,
    pub task: String,
    pub goal: String,
    pub initial_state: String,
    pub constraints: String,
    pub selected_tools: Vec<String>,
    pub applied_method: String,
    pub error: String,
    pub error_signature: String,
    pub root_cause: String,
    pub fix: String,
    pub verification: String,
    pub result: String,
    pub execution_time_ms: i64,
    pub token_usage: i64,
    pub user_feedback: String,
    pub reusability: f32,
    pub status: ExperienceStatus,
    pub repeat_count: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepeatedErrorCheck {
    pub error_signature: String,
    pub occurrence_count: usize,
    pub repeated: bool,
    pub failed_methods: Vec<String>,
    pub verified_fixes: Vec<String>,
}

/// Normalizes volatile numbers/hex/paths so identical errors produce the same signature.
pub fn compute_error_signature(error_text: &str) -> String {
    let trimmed = error_text.trim().to_lowercase();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut normalized = String::with_capacity(trimmed.len().min(200));
    let mut prev_digit = false;
    for ch in trimmed.chars().take(240) {
        if ch.is_ascii_digit() {
            if !prev_digit {
                normalized.push('#');
                prev_digit = true;
            }
        } else {
            prev_digit = false;
            if ch.is_alphanumeric() || matches!(ch, '_' | '-' | ':' | ' ') {
                normalized.push(ch);
            } else {
                normalized.push(' ');
            }
        }
    }
    let compact = normalized
        .split_whitespace()
        .take(18)
        .collect::<Vec<_>>()
        .join(" ");
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in compact.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("err_{h:016x}")
}

impl AgentStore {
    pub fn experience_record(&self, inp: ExperienceInput) -> MemoryResult<ExperienceRecord> {
        let now = Utc::now().to_rfc3339();
        let tools_json = serde_json::to_string(&inp.selected_tools)?;
        let err_sig = compute_error_signature(&inp.error);
        let embed_txt = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            inp.task, inp.goal, inp.applied_method, inp.error, inp.root_cause, inp.fix
        );
        let vec_blob = encode_f32_blob(&embed_local_hybrid(&embed_txt));
        let status_s = inp.status.as_str().to_string();
        let reuse = inp.reusability.clamp(0.0, 1.0);

        let id = self.with_retry("experience_record", |conn| {
            let prev_repeats: i64 = if err_sig.is_empty() {
                0
            } else {
                conn.query_row(
                    "SELECT COUNT(*) FROM experiences WHERE error_signature = ?1 AND workspace = ?2",
                    params![err_sig, inp.workspace],
                    |r| r.get(0),
                )?
            };
            let repeat_count = prev_repeats + 1;
            conn.execute(
                "INSERT INTO experiences (
                    workspace, task, goal, initial_state, constraints_text, selected_tools_json,
                    applied_method, error_text, error_signature, root_cause, fix_text, verification,
                    result_text, execution_time_ms, token_usage, user_feedback, reusability, status,
                    repeat_count, embedding_blob, created_at, updated_at
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6,
                    ?7, ?8, ?9, ?10, ?11, ?12,
                    ?13, ?14, ?15, ?16, ?17, ?18,
                    ?19, ?20, ?21, ?21
                 )",
                params![
                    inp.workspace,
                    inp.task,
                    inp.goal,
                    inp.initial_state,
                    inp.constraints,
                    tools_json,
                    inp.applied_method,
                    inp.error,
                    err_sig,
                    inp.root_cause,
                    inp.fix,
                    inp.verification,
                    inp.result,
                    inp.execution_time_ms,
                    inp.token_usage,
                    inp.user_feedback,
                    reuse,
                    status_s,
                    repeat_count,
                    vec_blob,
                    now
                ],
            )?;
            Ok(conn.last_insert_rowid())
        })?;

        self.experience_get(id)?
            .ok_or_else(|| crate::MemoryError::CorruptedData {
                entity: "experiences",
                id: id.to_string(),
                message: "inserted experience row missing on readback".into(),
            })
    }

    pub fn experience_get(&self, id: i64) -> MemoryResult<Option<ExperienceRecord>> {
        self.with_retry("experience_get", |conn| {
            conn.query_row(
                "SELECT id, workspace, task, goal, initial_state, constraints_text,
                        selected_tools_json, applied_method, error_text, error_signature,
                        root_cause, fix_text, verification, result_text, execution_time_ms,
                        token_usage, user_feedback, reusability, status, repeat_count,
                        created_at, updated_at
                 FROM experiences WHERE id = ?1",
                params![id],
                row_to_experience,
            )
            .optional()
        })
    }

    pub fn experience_search(
        &self,
        query: &str,
        workspace: Option<&str>,
        status_filter: Option<ExperienceStatus>,
        limit: usize,
    ) -> MemoryResult<Vec<(ExperienceRecord, f32)>> {
        let q = query.trim();
        let q_vec = embed_local_hybrid(q);
        let q_low = q.to_lowercase();
        let ws = workspace
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let st = status_filter.map(|s| s.as_str().to_string());
        let lim = limit.clamp(1, 50);

        self.with_retry("experience_search", |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, workspace, task, goal, initial_state, constraints_text,
                        selected_tools_json, applied_method, error_text, error_signature,
                        root_cause, fix_text, verification, result_text, execution_time_ms,
                        token_usage, user_feedback, reusability, status, repeat_count,
                        created_at, updated_at, embedding_blob
                 FROM experiences
                 WHERE (?1 IS NULL OR workspace = ?1)
                   AND (?2 IS NULL OR status = ?2)
                 ORDER BY updated_at DESC LIMIT 500",
            )?;
            let rows = stmt.query_map(params![ws, st], |r| {
                let rec = row_to_experience(r)?;
                let blob: Option<Vec<u8>> = r.get(22)?;
                Ok((rec, blob))
            })?;
            let mut scored = Vec::new();
            for row in rows {
                let (rec, blob) = row?;
                if q.is_empty() {
                    scored.push((rec, 1.0));
                    continue;
                }
                let sim = blob
                    .as_deref()
                    .map(|b| cosine_similarity(&q_vec, &decode_f32_blob(b)).max(0.0))
                    .unwrap_or(0.0);
                let hay = format!(
                    "{} {} {} {} {}",
                    rec.task, rec.goal, rec.error, rec.root_cause, rec.fix
                )
                .to_lowercase();
                let phrase = if hay.contains(&q_low) { 0.35 } else { 0.0 };
                let verified_bonus = match rec.status {
                    ExperienceStatus::Verified => 0.15,
                    ExperienceStatus::Tested => 0.08,
                    _ => 0.0,
                };
                let score = sim + phrase + verified_bonus;
                if score > 0.12 {
                    scored.push((rec, score));
                }
            }
            scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            scored.truncate(lim);
            Ok(scored)
        })
    }

    pub fn experience_verify(
        &self,
        id: i64,
        status: ExperienceStatus,
        verification: &str,
        feedback: Option<&str>,
    ) -> MemoryResult<Option<ExperienceRecord>> {
        let now = Utc::now().to_rfc3339();
        let st = status.as_str().to_string();
        let ver = verification.to_string();
        let fb = feedback.map(|s| s.to_string());
        self.with_retry("experience_verify", |conn| {
            let n = conn.execute(
                "UPDATE experiences
                 SET status = ?1, verification = ?2,
                     user_feedback = COALESCE(?3, user_feedback), updated_at = ?4
                 WHERE id = ?5",
                params![st, ver, fb, now, id],
            )?;
            if n == 0 {
                return Ok(None);
            }
            conn.query_row(
                "SELECT id, workspace, task, goal, initial_state, constraints_text,
                        selected_tools_json, applied_method, error_text, error_signature,
                        root_cause, fix_text, verification, result_text, execution_time_ms,
                        token_usage, user_feedback, reusability, status, repeat_count,
                        created_at, updated_at
                 FROM experiences WHERE id = ?1",
                params![id],
                row_to_experience,
            )
            .optional()
        })
    }

    pub fn experience_detect_repeated_error(
        &self,
        workspace: &str,
        error_text: &str,
    ) -> MemoryResult<RepeatedErrorCheck> {
        let sig = compute_error_signature(error_text);
        if sig.is_empty() {
            return Ok(RepeatedErrorCheck {
                error_signature: sig,
                occurrence_count: 0,
                repeated: false,
                failed_methods: Vec::new(),
                verified_fixes: Vec::new(),
            });
        }
        let ws = workspace.to_string();
        self.with_retry("experience_detect_repeated_error", |conn| {
            let mut stmt = conn.prepare(
                "SELECT applied_method, fix_text, status FROM experiences
                 WHERE workspace = ?1 AND error_signature = ?2
                 ORDER BY id DESC LIMIT 20",
            )?;
            let rows = stmt.query_map(params![ws, sig], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            let mut count = 0usize;
            let mut failed_methods = Vec::new();
            let mut verified_fixes = Vec::new();
            for row in rows {
                let (method, fix, status) = row?;
                count += 1;
                if !method.trim().is_empty()
                    && matches!(status.as_str(), "rejected" | "unverified" | "proposed")
                    && !failed_methods.contains(&method)
                {
                    failed_methods.push(method);
                }
                if !fix.trim().is_empty()
                    && matches!(status.as_str(), "verified" | "tested")
                    && !verified_fixes.contains(&fix)
                {
                    verified_fixes.push(fix);
                }
            }
            Ok(RepeatedErrorCheck {
                error_signature: sig.clone(),
                occurrence_count: count,
                repeated: count >= 2,
                failed_methods,
                verified_fixes,
            })
        })
    }

    pub fn experience_compare(
        &self,
        id_a: i64,
        id_b: i64,
    ) -> MemoryResult<Option<serde_json::Value>> {
        let a = self.experience_get(id_a)?;
        let b = self.experience_get(id_b)?;
        let (Some(ea), Some(eb)) = (a, b) else {
            return Ok(None);
        };
        Ok(Some(serde_json::json!({
            "a": ea,
            "b": eb,
            "time_delta_ms": eb.execution_time_ms - ea.execution_time_ms,
            "token_delta": eb.token_usage - ea.token_usage,
            "same_error_signature": !ea.error_signature.is_empty() && ea.error_signature == eb.error_signature,
            "reusability_delta": (eb.reusability - ea.reusability),
        })))
    }
}

fn row_to_experience(r: &rusqlite::Row<'_>) -> rusqlite::Result<ExperienceRecord> {
    let tools_json: String = r.get(6)?;
    let status_s: String = r.get(18)?;
    Ok(ExperienceRecord {
        id: r.get(0)?,
        workspace: r.get(1)?,
        task: r.get(2)?,
        goal: r.get(3)?,
        initial_state: r.get(4)?,
        constraints: r.get(5)?,
        selected_tools: serde_json::from_str(&tools_json).unwrap_or_default(),
        applied_method: r.get(7)?,
        error: r.get(8)?,
        error_signature: r.get(9)?,
        root_cause: r.get(10)?,
        fix: r.get(11)?,
        verification: r.get(12)?,
        result: r.get(13)?,
        execution_time_ms: r.get(14)?,
        token_usage: r.get(15)?,
        user_feedback: r.get(16)?,
        reusability: r.get::<_, f64>(17)? as f32,
        status: ExperienceStatus::parse(&status_s).unwrap_or(ExperienceStatus::Unverified),
        repeat_count: r.get(19)?,
        created_at: r.get(20)?,
        updated_at: r.get(21)?,
    })
}
