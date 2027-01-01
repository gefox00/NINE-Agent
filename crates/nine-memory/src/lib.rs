//! Persistent Memory Management (SQLite WAL + FTS5 BM25 + Japanese LIKE fallback),
//! Safe Schema Migrations with Pre-Migration Backups, Session Store, Archived Raw Messages,
//! Durable Checkpoints, Crash-Recovery Turn Runs, and Workspace Rules Loader.

pub mod experience;
pub mod knowledge;
pub mod rag;
pub use experience::{ExperienceInput, ExperienceRecord, RepeatedErrorCheck};
pub use knowledge::{
    wrap_untrusted_reference_xml, AttachmentRegistryRecord, EntityInput, KnowledgeDeleteReport,
    KnowledgeDetail, KnowledgeMetadataUpdate, KnowledgeSearchOptions, RelationInput,
};
pub use rag::{
    RagCollectionStat, RagDocInput, RagDocument, RagIngestOutcome, RagSearchHit, RagStats,
};

use chrono::{DateTime, Utc};
use nine_protocol::{
    ChatMessage, FileCheckpoint, MemoryEntry, MemoryLayer, MemoryScope, SessionSummary,
    TurnRunRecord, TurnState,
};
use rusqlite::{params, Connection, ErrorCode};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use thiserror::Error;
use tracing::{debug, warn};

// v5: turn_runs.input_id / output_id. These columns were added to the
// migration body while the version stayed at 4, so existing v4 databases
// returned early in migrate_schema and never received them.
pub const CURRENT_SCHEMA_VERSION: i32 = 5;

#[derive(Debug, Error)]
pub enum MemoryError {
    #[error("failed to open sqlite database at {path}: {source}")]
    DbOpen {
        path: String,
        #[source]
        source: rusqlite::Error,
    },
    #[error("sqlite mutex poisoned during {op}")]
    LockPoisoned { op: &'static str },
    #[error("sqlite database is busy/locked during {op} after {attempts} attempt(s): {message}")]
    Busy {
        op: &'static str,
        attempts: u32,
        message: String,
    },
    #[error("sqlite database is read-only during {op}: {message}")]
    ReadOnly { op: &'static str, message: String },
    #[error("corrupted data in {entity} ({id}): {message}")]
    CorruptedData {
        entity: &'static str,
        id: String,
        message: String,
    },
    #[error("schema migration failed from v{from} to v{to}: {message}")]
    MigrationFailed { from: i32, to: i32, message: String },
    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("sqlite error during {op}: {source}")]
    Sqlite {
        op: &'static str,
        #[source]
        source: rusqlite::Error,
    },
    #[error("filesystem io error: {0}")]
    Io(#[from] std::io::Error),
}

impl MemoryError {
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Busy { .. })
    }
}

pub type MemoryResult<T> = std::result::Result<T, MemoryError>;

/// Input record for storing or upserting a persistent memory.
#[derive(Debug, Clone)]
pub struct MemoryCreate {
    pub scope: String,
    pub layer: String,
    pub category: String,
    pub title: String,
    pub content: String,
    pub tags: Vec<String>,
    pub importance: i32,
    pub pinned: bool,
    pub source: String,
    pub confidence: f32,
    pub expires_at: Option<DateTime<Utc>>,
}

impl MemoryCreate {
    pub fn new(
        scope: impl Into<String>,
        category: impl Into<String>,
        title: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        let cat = category.into();
        let default_layer = match cat.as_str() {
            "procedure" | "skill" => MemoryLayer::Procedural,
            "preference" => MemoryLayer::User,
            "decision" | "codebase" => MemoryLayer::Project,
            "error_fix" => MemoryLayer::Episodic,
            _ => MemoryLayer::Semantic,
        };
        Self {
            scope: scope.into(),
            layer: default_layer.as_str().to_string(),
            category: cat,
            title: title.into(),
            content: content.into(),
            tags: Vec::new(),
            importance: 5,
            pinned: false,
            source: "agent".to_string(),
            confidence: 1.0,
            expires_at: None,
        }
    }
}

/// Archived original message entry for non-destructive context compression.
#[derive(Debug, Clone)]
pub struct ArchivedMessage {
    pub archive_id: String,
    pub session_id: String,
    pub msg_index: usize,
    pub message: ChatMessage,
    pub created_at: String,
}

/// Parameters for persisting a session snapshot atomically.
#[derive(Debug, Clone, Copy)]
pub struct SessionSaveRecord<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub workspace: &'a str,
    pub messages: &'a [ChatMessage],
    pub summary_json: Option<&'a str>,
    pub summary_version: u32,
    pub turn_state: TurnState,
}

/// Loaded session snapshot from SQLite.
#[derive(Debug, Clone)]
pub struct LoadedSession {
    pub summary: SessionSummary,
    pub messages: Vec<ChatMessage>,
    pub summary_json: Option<String>,
}

/// Integrity and diagnostic snapshot for `nine-agent doctor`.
#[derive(Debug, Clone)]
pub struct DbHealthReport {
    pub db_path: PathBuf,
    pub schema_version: i32,
    pub integrity_ok: bool,
    pub integrity_detail: String,
    pub memory_count: usize,
    pub session_count: usize,
    pub archived_message_count: usize,
    pub interrupted_turn_count: usize,
    pub backup_count: usize,
}

fn classify_sqlite_err(op: &'static str, err: rusqlite::Error, attempts: u32) -> MemoryError {
    if let rusqlite::Error::SqliteFailure(ref ffi, ref msg) = err {
        let detail = msg
            .clone()
            .unwrap_or_else(|| format!("{:?} (extended={})", ffi.code, ffi.extended_code));
        match ffi.code {
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => {
                return MemoryError::Busy {
                    op,
                    attempts,
                    message: detail,
                };
            }
            ErrorCode::ReadOnly => {
                return MemoryError::ReadOnly {
                    op,
                    message: detail,
                };
            }
            _ => {}
        }
    }
    MemoryError::Sqlite { op, source: err }
}

fn is_sqlite_busy(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(ffi, _)
            if matches!(ffi.code, ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    )
}

/// Unified SQLite-backed store for long-term agent memories, sessions, archived context,
/// durable checkpoints, and crash-recovery turn records.
#[derive(Clone)]
pub struct AgentStore {
    conn: Arc<Mutex<Connection>>,
    db_path: PathBuf,
}

impl AgentStore {
    pub fn open(db_path: impl AsRef<Path>) -> MemoryResult<Self> {
        let db_path = db_path.as_ref().to_path_buf();
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut conn = Connection::open(&db_path).map_err(|source| MemoryError::DbOpen {
            path: db_path.display().to_string(),
            source,
        })?;

        conn.busy_timeout(Duration::from_millis(5_000))
            .map_err(|e| classify_sqlite_err("busy_timeout", e, 1))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;",
        )
        .map_err(|e| classify_sqlite_err("pragma_init", e, 1))?;

        migrate_schema(&mut conn, &db_path)?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path,
        })
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    /// Toggles SQLite `PRAGMA query_only` on the underlying connection (useful for safe
    /// read-only inspection mode and deterministic persistence fault-injection tests).
    pub fn set_query_only(&self, enabled: bool) -> MemoryResult<()> {
        let val = if enabled { "ON" } else { "OFF" };
        self.with_retry("set_query_only", |conn| {
            conn.execute_batch(&format!("PRAGMA query_only = {val};"))
        })
    }

    /// Acquires the DB mutex safely (no unwrap panic) and retries transient SQLITE_BUSY/LOCKED
    /// with bounded exponential backoff.
    fn with_retry<T>(
        &self,
        op: &'static str,
        mut f: impl FnMut(&mut Connection) -> Result<T, rusqlite::Error>,
    ) -> MemoryResult<T> {
        const MAX_ATTEMPTS: u32 = 4;
        let t0 = Instant::now();
        for attempt in 1..=MAX_ATTEMPTS {
            let mut guard = self
                .conn
                .lock()
                .map_err(|_| MemoryError::LockPoisoned { op })?;
            match f(&mut guard) {
                Ok(v) => {
                    let ms = t0.elapsed().as_millis();
                    if ms > 50 {
                        debug!(op, db_latency_ms = ms as u64, attempt, "sqlite op slow");
                    }
                    return Ok(v);
                }
                Err(e) if is_sqlite_busy(&e) && attempt < MAX_ATTEMPTS => {
                    drop(guard);
                    let backoff_ms = 25u64 * (1u64 << (attempt - 1));
                    warn!(
                        op,
                        attempt, backoff_ms, "sqlite busy, retrying with backoff"
                    );
                    std::thread::sleep(Duration::from_millis(backoff_ms));
                }
                Err(e) => return Err(classify_sqlite_err(op, e, attempt)),
            }
        }
        Err(MemoryError::Busy {
            op,
            attempts: MAX_ATTEMPTS,
            message: "exhausted retries".into(),
        })
    }

    // ---------- Health & Diagnostics ----------

    pub fn integrity_check(&self) -> MemoryResult<DbHealthReport> {
        let (schema_version, integrity_detail, mem_cnt, sess_cnt, arch_cnt, int_cnt) = self
            .with_retry("integrity_check", |conn| {
                let ver: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
                let check: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
                let mem_cnt: i64 =
                    conn.query_row("SELECT COUNT(*) FROM memories", [], |r| r.get(0))?;
                let sess_cnt: i64 =
                    conn.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))?;
                let arch_cnt: i64 =
                    conn.query_row("SELECT COUNT(*) FROM archived_messages", [], |r| r.get(0))?;
                let int_cnt: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM turn_runs WHERE state = 'interrupted'",
                    [],
                    |r| r.get(0),
                )?;
                Ok((ver, check, mem_cnt, sess_cnt, arch_cnt, int_cnt))
            })?;

        let backup_count = self
            .db_path
            .parent()
            .and_then(|dir| std::fs::read_dir(dir).ok())
            .map(|rd| {
                let prefix = format!(
                    "{}.bak_",
                    self.db_path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                );
                rd.flatten()
                    .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
                    .count()
            })
            .unwrap_or(0);

        Ok(DbHealthReport {
            db_path: self.db_path.clone(),
            schema_version,
            integrity_ok: integrity_detail.eq_ignore_ascii_case("ok"),
            integrity_detail,
            memory_count: mem_cnt.max(0) as usize,
            session_count: sess_cnt.max(0) as usize,
            archived_message_count: arch_cnt.max(0) as usize,
            interrupted_turn_count: int_cnt.max(0) as usize,
            backup_count,
        })
    }

    // ---------- Memory Operations (Phase 8 Lifecycle) ----------

    /// Stores a memory with automatic deduplication & superseding:
    /// - If an active memory with the same `(scope, normalized title)` has identical content,
    ///   updates its timestamp/importance/pinned in-place (no duplicate).
    /// - If content changed, inserts the new version and sets `superseded_by` on the old entry
    ///   so outdated specs are retained for audit but never returned as active truth.
    pub fn memory_store(&self, req: MemoryCreate) -> MemoryResult<MemoryEntry> {
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let tags_json = serde_json::to_string(&req.tags)?;
        let imp = req.importance.clamp(1, 10);
        let conf = req.confidence.clamp(0.0, 1.0);
        let exp_s = req.expires_at.map(|d| d.to_rfc3339());
        let scope = normalize_scope(&req.scope);
        let layer = MemoryLayer::parse(&req.layer)
            .unwrap_or(MemoryLayer::Semantic)
            .as_str()
            .to_string();
        let norm_title = req.title.trim().to_lowercase();

        let inserted_or_updated = self.with_retry("memory_store", |conn| {
            let tx = conn.transaction()?;

            let existing: Option<(i64, String)> = {
                let mut stmt = tx.prepare(
                    "SELECT id, content FROM memories
                     WHERE scope = ?1 AND lower(trim(title)) = ?2 AND superseded_by IS NULL
                     ORDER BY updated_at DESC LIMIT 1",
                )?;
                let mut rows = stmt.query(params![scope, norm_title])?;
                if let Some(r) = rows.next()? {
                    Some((r.get(0)?, r.get(1)?))
                } else {
                    None
                }
            };

            if let Some((old_id, old_content)) = existing {
                if old_content.trim() == req.content.trim() {
                    tx.execute(
                        "UPDATE memories
                         SET layer = ?1, category = ?2, tags_json = ?3, importance = ?4, pinned = ?5,
                             source = ?6, confidence = ?7, expires_at = ?8, updated_at = ?9
                         WHERE id = ?10",
                        params![
                            layer,
                            req.category,
                            tags_json,
                            imp,
                            req.pinned as i32,
                            req.source,
                            conf,
                            exp_s,
                            now_s,
                            old_id
                        ],
                    )?;
                    let entry = tx.query_row(
                        "SELECT id, scope, category, title, content, tags_json, importance, pinned,
                                created_at, updated_at, source, confidence, last_accessed, superseded_by, expires_at, layer
                         FROM memories WHERE id = ?1",
                        params![old_id],
                        row_to_memory,
                    )?;
                    tx.commit()?;
                    return Ok(either_entry(entry));
                }

                tx.execute(
                    "INSERT INTO memories (scope, layer, category, title, content, tags_json, importance, pinned,
                                           created_at, updated_at, source, confidence, expires_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                    params![
                        scope,
                        layer,
                        req.category,
                        req.title.trim(),
                        req.content,
                        tags_json,
                        imp,
                        req.pinned as i32,
                        now_s,
                        now_s,
                        req.source,
                        conf,
                        exp_s
                    ],
                )?;
                let new_id = tx.last_insert_rowid();
                tx.execute(
                    "UPDATE memories SET superseded_by = ?1, pinned = 0, updated_at = ?2 WHERE id = ?3",
                    params![new_id, now_s, old_id],
                )?;
                tx.commit()?;
                return Ok(either_id(new_id));
            }

            tx.execute(
                "INSERT INTO memories (scope, layer, category, title, content, tags_json, importance, pinned,
                                       created_at, updated_at, source, confidence, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    scope,
                    layer,
                    req.category,
                    req.title.trim(),
                    req.content,
                    tags_json,
                    imp,
                    req.pinned as i32,
                    now_s,
                    now_s,
                    req.source,
                    conf,
                    exp_s
                ],
            )?;
            let id = tx.last_insert_rowid();
            tx.commit()?;
            Ok(either_id(id))
        })?;

        Ok(match inserted_or_updated {
            StoreOutcome::Existing(e) => *e,
            StoreOutcome::NewId(id) => MemoryEntry {
                id,
                scope,
                layer,
                category: req.category,
                title: req.title.trim().to_string(),
                content: req.content,
                tags: req.tags,
                importance: imp,
                pinned: req.pinned,
                created_at: now,
                updated_at: now,
                source: req.source,
                confidence: conf,
                last_accessed: None,
                superseded_by: None,
                expires_at: req.expires_at,
            },
        })
    }

    pub fn memory_update(
        &self,
        id: i64,
        title: Option<&str>,
        content: Option<&str>,
        importance: Option<i32>,
        pinned: Option<bool>,
    ) -> MemoryResult<Option<MemoryEntry>> {
        let now_s = Utc::now().to_rfc3339();
        self.with_retry("memory_update", |conn| {
            let tx = conn.transaction()?;
            let existing = tx.query_row(
                "SELECT id, scope, category, title, content, tags_json, importance, pinned,
                        created_at, updated_at, source, confidence, last_accessed, superseded_by, expires_at, layer
                 FROM memories WHERE id = ?1",
                params![id],
                row_to_memory,
            );
            let Ok(cur) = existing else {
                return Ok(None);
            };
            let new_title = title.unwrap_or(&cur.title);
            let new_content = content.unwrap_or(&cur.content);
            let new_imp = importance.unwrap_or(cur.importance).clamp(1, 10);
            let new_pin = pinned.unwrap_or(cur.pinned);
            tx.execute(
                "UPDATE memories SET title = ?1, content = ?2, importance = ?3, pinned = ?4, updated_at = ?5 WHERE id = ?6",
                params![new_title, new_content, new_imp, new_pin as i32, now_s, id],
            )?;
            let updated = tx.query_row(
                "SELECT id, scope, category, title, content, tags_json, importance, pinned,
                        created_at, updated_at, source, confidence, last_accessed, superseded_by, expires_at, layer
                 FROM memories WHERE id = ?1",
                params![id],
                row_to_memory,
            )?;
            tx.commit()?;
            Ok(Some(updated))
        })
    }

    pub fn memory_search(
        &self,
        query: &str,
        scope: Option<&str>,
        category: Option<&str>,
        limit: usize,
    ) -> MemoryResult<Vec<MemoryEntry>> {
        let limit = limit.clamp(1, 50) as i64;
        let trimmed = query.trim().to_string();
        let now_s = Utc::now().to_rfc3339();
        let scope_owned = scope.map(normalize_scope);
        let cat_owned = category.map(|s| s.to_string());

        self.with_retry("memory_search", |conn| {
            let mut results = Vec::new();
            if !trimmed.is_empty() {
                let fts_tokens: Vec<String> = trimmed
                    .split_whitespace()
                    .map(|t| {
                        let clean: String = t
                            .chars()
                            .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                            .collect();
                        if clean.is_empty() {
                            String::new()
                        } else {
                            format!("\"{clean}\"*")
                        }
                    })
                    .filter(|s| !s.is_empty())
                    .collect();

                if !fts_tokens.is_empty() {
                    let fts_q = fts_tokens.join(" OR ");
                    let sql = "
                        SELECT m.id, m.scope, m.category, m.title, m.content, m.tags_json,
                               m.importance, m.pinned, m.created_at, m.updated_at,
                               m.source, m.confidence, m.last_accessed, m.superseded_by, m.expires_at, m.layer
                        FROM memories_fts f
                        JOIN memories m ON m.id = f.rowid
                        WHERE memories_fts MATCH ?1
                          AND m.superseded_by IS NULL
                          AND (m.expires_at IS NULL OR m.expires_at > ?5)
                          AND (?2 IS NULL OR m.scope = ?2 OR m.scope IN ('global', 'user'))
                          AND (?3 IS NULL OR m.category = ?3)
                        ORDER BY m.pinned DESC, (bm25(memories_fts) - m.importance * 0.25) ASC
                        LIMIT ?4";
                    match conn.prepare(sql) {
                        Ok(mut stmt) => {
                            let rows = stmt.query_map(
                                params![fts_q, scope_owned, cat_owned, limit, now_s],
                                row_to_memory,
                            )?;
                            for r in rows {
                                results.push(r?);
                            }
                        }
                        Err(e) => {
                            warn!(error = %e, "fts5 search query failed; falling back to LIKE");
                        }
                    }
                }
            }

            // Japanese/CJK substring fallback (default unicode61 tokenizer splits on whitespace)
            if results.is_empty() {
                let pat = format!("%{trimmed}%");
                let sql = "
                    SELECT id, scope, category, title, content, tags_json,
                           importance, pinned, created_at, updated_at,
                           source, confidence, last_accessed, superseded_by, expires_at, layer
                    FROM memories
                    WHERE (?1 = '%%' OR title LIKE ?1 OR content LIKE ?1 OR tags_json LIKE ?1)
                      AND superseded_by IS NULL
                      AND (expires_at IS NULL OR expires_at > ?5)
                      AND (?2 IS NULL OR scope = ?2 OR scope IN ('global', 'user'))
                      AND (?3 IS NULL OR category = ?3)
                    ORDER BY pinned DESC, importance DESC, updated_at DESC
                    LIMIT ?4";
                let mut stmt = conn.prepare(sql)?;
                let rows = stmt.query_map(
                    params![pat, scope_owned, cat_owned, limit, now_s],
                    row_to_memory,
                )?;
                for r in rows {
                    results.push(r?);
                }
            }

            // Record access timestamp on returned entries
            for m in &results {
                let _ = conn.execute(
                    "UPDATE memories SET last_accessed = ?1 WHERE id = ?2",
                    params![now_s, m.id],
                );
            }
            Ok(results)
        })
    }

    pub fn memory_list(&self, scope: Option<&str>, limit: usize) -> MemoryResult<Vec<MemoryEntry>> {
        let limit = limit.clamp(1, 200) as i64;
        let now_s = Utc::now().to_rfc3339();
        let scope_owned = scope.map(normalize_scope);

        self.with_retry("memory_list", |conn| {
            let sql = "
                SELECT id, scope, category, title, content, tags_json,
                       importance, pinned, created_at, updated_at,
                       source, confidence, last_accessed, superseded_by, expires_at, layer
                FROM memories
                WHERE superseded_by IS NULL
                  AND (expires_at IS NULL OR expires_at > ?3)
                  AND (?1 IS NULL OR scope = ?1 OR scope IN ('global', 'user'))
                ORDER BY pinned DESC, importance DESC, updated_at DESC
                LIMIT ?2";
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map(params![scope_owned, limit, now_s], row_to_memory)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
    }

    pub fn memory_pinned(&self, scope: &str, limit: usize) -> MemoryResult<Vec<MemoryEntry>> {
        let limit = limit.clamp(1, 50) as i64;
        let now_s = Utc::now().to_rfc3339();
        let scope_owned = normalize_scope(scope);

        self.with_retry("memory_pinned", |conn| {
            let sql = "
                SELECT id, scope, category, title, content, tags_json,
                       importance, pinned, created_at, updated_at,
                       source, confidence, last_accessed, superseded_by, expires_at, layer
                FROM memories
                WHERE pinned = 1
                  AND superseded_by IS NULL
                  AND (expires_at IS NULL OR expires_at > ?3)
                  AND (scope = ?1 OR scope IN ('global', 'user'))
                ORDER BY importance DESC, updated_at DESC
                LIMIT ?2";
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map(params![scope_owned, limit, now_s], row_to_memory)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
    }

    /// Selects pinned memories within an explicit token budget so prompt size remains bounded.
    pub fn memory_pinned_within_budget(
        &self,
        scope: &str,
        max_tokens: usize,
    ) -> MemoryResult<Vec<MemoryEntry>> {
        let all = self.memory_pinned(scope, 40)?;
        let mut selected = Vec::new();
        let mut used = 0usize;
        for m in all {
            let est = estimate_rough_tokens(&m.title) + estimate_rough_tokens(&m.content) + 12;
            if used + est > max_tokens && !selected.is_empty() {
                break;
            }
            used += est;
            selected.push(m);
        }
        Ok(selected)
    }

    pub fn memory_set_pinned(&self, id: i64, pinned: bool) -> MemoryResult<bool> {
        let now_s = Utc::now().to_rfc3339();
        self.with_retry("memory_set_pinned", |conn| {
            let n = conn.execute(
                "UPDATE memories SET pinned = ?1, updated_at = ?2 WHERE id = ?3",
                params![pinned as i32, now_s, id],
            )?;
            Ok(n > 0)
        })
    }

    pub fn memory_delete(&self, id: i64) -> MemoryResult<bool> {
        self.with_retry("memory_delete", |conn| {
            let n = conn.execute("DELETE FROM memories WHERE id = ?1", params![id])?;
            Ok(n > 0)
        })
    }

    pub fn memory_forget(&self, id: i64) -> MemoryResult<bool> {
        self.memory_delete(id)
    }

    /// Detects potential conflicts & superseded history chains inside the memory store.
    pub fn memory_conflicts(&self, scope: Option<&str>) -> MemoryResult<Vec<serde_json::Value>> {
        let scope_owned = scope.map(normalize_scope);
        self.with_retry("memory_conflicts", |conn| {
            let mut conflicts = Vec::new();
            // 1. Superseded entries (old -> new chain)
            let mut sup_stmt = conn.prepare(
                "SELECT old.id, old.scope, old.title, old.content, old.updated_at,
                        new.id, new.content, new.updated_at, new.source
                 FROM memories old
                 JOIN memories new ON new.id = old.superseded_by
                 WHERE (?1 IS NULL OR old.scope = ?1)
                 ORDER BY new.updated_at DESC LIMIT 50",
            )?;
            let sup_rows = sup_stmt.query_map(params![scope_owned], |r| {
                Ok(serde_json::json!({
                    "kind": "superseded_chain",
                    "scope": r.get::<_, String>(1)?,
                    "title": r.get::<_, String>(2)?,
                    "old_id": r.get::<_, i64>(0)?,
                    "old_excerpt": r.get::<_, String>(3)?.chars().take(160).collect::<String>(),
                    "old_updated_at": r.get::<_, String>(4)?,
                    "new_id": r.get::<_, i64>(5)?,
                    "new_excerpt": r.get::<_, String>(6)?.chars().take(160).collect::<String>(),
                    "new_updated_at": r.get::<_, String>(7)?,
                    "new_source": r.get::<_, String>(8)?,
                }))
            })?;
            for row in sup_rows {
                conflicts.push(row?);
            }

            // 2. Active entries with matching title across different scopes (possible override ambiguity)
            let mut amb_stmt = conn.prepare(
                "SELECT a.id, a.scope, a.title, a.content, a.updated_at,
                        b.id, b.scope, b.content, b.updated_at
                 FROM memories a
                 JOIN memories b ON lower(trim(a.title)) = lower(trim(b.title)) AND a.id < b.id
                 WHERE a.superseded_by IS NULL AND b.superseded_by IS NULL
                   AND a.content <> b.content
                   AND (?1 IS NULL OR a.scope = ?1 OR b.scope = ?1)
                 LIMIT 50",
            )?;
            let amb_rows = amb_stmt.query_map(params![scope_owned], |r| {
                Ok(serde_json::json!({
                    "kind": "active_content_divergence",
                    "title": r.get::<_, String>(2)?,
                    "entry_a": {
                        "id": r.get::<_, i64>(0)?,
                        "scope": r.get::<_, String>(1)?,
                        "excerpt": r.get::<_, String>(3)?.chars().take(160).collect::<String>(),
                        "updated_at": r.get::<_, String>(4)?,
                    },
                    "entry_b": {
                        "id": r.get::<_, i64>(5)?,
                        "scope": r.get::<_, String>(6)?,
                        "excerpt": r.get::<_, String>(7)?.chars().take(160).collect::<String>(),
                        "updated_at": r.get::<_, String>(8)?,
                    }
                }))
            })?;
            for row in amb_rows {
                conflicts.push(row?);
            }
            Ok(conflicts)
        })
    }

    pub fn memory_count(&self) -> MemoryResult<usize> {
        self.with_retry("memory_count", |conn| {
            let c: i64 = conn.query_row(
                "SELECT COUNT(*) FROM memories WHERE superseded_by IS NULL",
                [],
                |r| r.get(0),
            )?;
            Ok(c.max(0) as usize)
        })
    }

    // ---------- Session Operations ----------

    pub fn session_save(&self, rec: &SessionSaveRecord<'_>) -> MemoryResult<()> {
        let now = Utc::now().to_rfc3339();
        let msgs_json = serde_json::to_string(rec.messages)?;
        let state_s = rec.turn_state.as_str().to_string();
        let id_s = rec.id.to_string();
        let title_s = rec.title.to_string();
        let ws_s = rec.workspace.to_string();
        let sum_opt = rec.summary_json.map(|s| s.to_string());
        let summary_version = rec.summary_version;

        self.with_retry("session_save", |conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "INSERT INTO sessions (id, title, workspace, messages_json, summary_json, summary_version, turn_state, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET
                    title = excluded.title,
                    messages_json = excluded.messages_json,
                    summary_json = COALESCE(excluded.summary_json, sessions.summary_json),
                    summary_version = excluded.summary_version,
                    turn_state = excluded.turn_state,
                    updated_at = excluded.updated_at",
                params![
                    id_s,
                    title_s,
                    ws_s,
                    msgs_json,
                    sum_opt,
                    summary_version as i64,
                    state_s,
                    now,
                    now
                ],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    pub fn session_load(&self, id: &str) -> MemoryResult<Option<LoadedSession>> {
        let id_owned = id.to_string();
        let raw = self.with_retry("session_load", |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, title, workspace, messages_json, summary_json, summary_version, turn_state, created_at, updated_at
                 FROM sessions WHERE id = ?1",
            )?;
            let mut rows = stmt.query(params![id_owned])?;
            if let Some(row) = rows.next()? {
                Ok(Some((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                )))
            } else {
                Ok(None)
            }
        })?;

        let Some((
            sid,
            title,
            workspace,
            msgs_json,
            summary_json,
            sum_ver,
            state_s,
            created,
            updated,
        )) = raw
        else {
            return Ok(None);
        };

        let msgs: Vec<ChatMessage> =
            serde_json::from_str(&msgs_json).map_err(|e| MemoryError::CorruptedData {
                entity: "session.messages_json",
                id: sid.clone(),
                message: e.to_string(),
            })?;

        let sum = SessionSummary {
            id: sid,
            title,
            workspace,
            message_count: msgs.len(),
            created_at: created,
            updated_at: updated,
            turn_state: parse_turn_state(&state_s),
            unsaved: false,
            summary_version: sum_ver.max(0) as u32,
        };
        Ok(Some(LoadedSession {
            summary: sum,
            messages: msgs,
            summary_json,
        }))
    }

    pub fn session_list(&self, limit: usize) -> MemoryResult<Vec<SessionSummary>> {
        let limit = limit.clamp(1, 100) as i64;
        let rows = self.with_retry("session_list", |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, title, workspace, messages_json, summary_version, turn_state, created_at, updated_at
                 FROM sessions ORDER BY updated_at DESC LIMIT ?1",
            )?;
            let mapped = stmt.query_map(params![limit], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, String>(7)?,
                ))
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })?;

        let mut out = Vec::with_capacity(rows.len());
        for (id, title, workspace, msgs_json, sum_ver, state_s, created_at, updated_at) in rows {
            let message_count = match serde_json::from_str::<Vec<ChatMessage>>(&msgs_json) {
                Ok(v) => v.len(),
                Err(e) => {
                    warn!(session_id = %id, error = %e, "corrupted messages_json in session_list");
                    0
                }
            };
            out.push(SessionSummary {
                id,
                title,
                workspace,
                message_count,
                created_at,
                updated_at,
                turn_state: parse_turn_state(&state_s),
                unsaved: false,
                summary_version: sum_ver.max(0) as u32,
            });
        }
        Ok(out)
    }

    pub fn session_delete(&self, id: &str) -> MemoryResult<bool> {
        let id_owned = id.to_string();
        self.with_retry("session_delete", |conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "DELETE FROM archived_messages WHERE session_id = ?1",
                params![id_owned],
            )?;
            tx.execute(
                "DELETE FROM turn_runs WHERE session_id = ?1",
                params![id_owned],
            )?;
            let n = tx.execute("DELETE FROM sessions WHERE id = ?1", params![id_owned])?;
            tx.commit()?;
            Ok(n > 0)
        })
    }

    // ---------- Archived Original Messages (Phase 3 Non-Destructive Context) ----------

    pub fn archive_messages(
        &self,
        session_id: &str,
        items: &[(String, usize, ChatMessage)],
    ) -> MemoryResult<()> {
        if items.is_empty() {
            return Ok(());
        }
        let now = Utc::now().to_rfc3339();
        let mut serialized = Vec::with_capacity(items.len());
        for (aid, idx, msg) in items {
            let json_s = serde_json::to_string(msg)?;
            let role_s = format!("{:?}", msg.role).to_ascii_lowercase();
            serialized.push((aid.clone(), *idx as i64, role_s, json_s));
        }
        let sid = session_id.to_string();
        self.with_retry("archive_messages", |conn| {
            let tx = conn.transaction()?;
            {
                let mut stmt = tx.prepare(
                    "INSERT OR REPLACE INTO archived_messages (archive_id, session_id, msg_index, role, message_json, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?;
                for (aid, idx, role_s, json_s) in &serialized {
                    stmt.execute(params![aid, sid, idx, role_s, json_s, now])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    pub fn get_archived_message(&self, archive_id: &str) -> MemoryResult<Option<ArchivedMessage>> {
        let aid = archive_id.to_string();
        let raw = self.with_retry("get_archived_message", |conn| {
            let mut stmt = conn.prepare(
                "SELECT archive_id, session_id, msg_index, message_json, created_at
                 FROM archived_messages WHERE archive_id = ?1",
            )?;
            let mut rows = stmt.query(params![aid])?;
            if let Some(r) = rows.next()? {
                Ok(Some((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                )))
            } else {
                Ok(None)
            }
        })?;

        let Some((archive_id, session_id, idx, msg_json, created_at)) = raw else {
            return Ok(None);
        };
        let message: ChatMessage =
            serde_json::from_str(&msg_json).map_err(|e| MemoryError::CorruptedData {
                entity: "archived_messages.message_json",
                id: archive_id.clone(),
                message: e.to_string(),
            })?;
        Ok(Some(ArchivedMessage {
            archive_id,
            session_id,
            msg_index: idx.max(0) as usize,
            message,
            created_at,
        }))
    }

    pub fn list_archived_ids(&self, session_id: &str) -> MemoryResult<Vec<String>> {
        let sid = session_id.to_string();
        self.with_retry("list_archived_ids", |conn| {
            let mut stmt = conn.prepare(
                "SELECT archive_id FROM archived_messages WHERE session_id = ?1 ORDER BY msg_index ASC",
            )?;
            let rows = stmt.query_map(params![sid], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
    }

    // ---------- Crash-Recovery Turn Runs (Phase 5) ----------

    pub fn turn_run_upsert(&self, rec: &TurnRunRecord) -> MemoryResult<()> {
        let side_json = serde_json::to_string(&rec.executed_side_effects)?;
        let state_s = rec.state.as_str().to_string();
        self.with_retry("turn_run_upsert", |conn| {
            conn.execute(
                "INSERT INTO turn_runs (turn_id, input_id, output_id, session_id, state, user_input, side_effects_json, error_message, started_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(turn_id) DO UPDATE SET
                    input_id = excluded.input_id,
                    output_id = excluded.output_id,
                    state = excluded.state,
                    side_effects_json = excluded.side_effects_json,
                    error_message = excluded.error_message,
                    updated_at = excluded.updated_at",
                params![
                    rec.turn_id,
                    rec.input_id,
                    rec.output_id,
                    rec.session_id,
                    state_s,
                    rec.user_input,
                    side_json,
                    rec.error_message,
                    rec.started_at,
                    rec.updated_at
                ],
            )?;
            Ok(())
        })
    }

    /// On process startup, marks any previously in-flight turns as `Interrupted` so the UI/user
    /// can inspect recorded side effects without silently re-executing them.
    pub fn recover_interrupted_turns(&self) -> MemoryResult<Vec<TurnRunRecord>> {
        let now = Utc::now().to_rfc3339();
        let rows = self.with_retry("recover_interrupted_turns", |conn| {
            let tx = conn.transaction()?;
            let mut stale = Vec::new();
            {
                let mut stmt = tx.prepare(
                    "SELECT turn_id, input_id, output_id, session_id, user_input, side_effects_json, error_message, started_at
                     FROM turn_runs
                     WHERE state IN ('queued', 'running', 'waiting_for_approval', 'executing_tool', 'compacting', 'cancelling')",
                )?;
                let mapped = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, String>(7)?,
                    ))
                })?;
                for r in mapped {
                    stale.push(r?);
                }
            }
            // SELECT order: turn_id, input_id, output_id, session_id, ...
            for (tid, _, _, sid, _, _, _, _) in &stale {
                tx.execute(
                    "UPDATE turn_runs SET state = 'interrupted', error_message = COALESCE(error_message, 'Process terminated before turn completed'), updated_at = ?1 WHERE turn_id = ?2",
                    params![now, tid],
                )?;
                tx.execute(
                    "UPDATE sessions SET turn_state = 'interrupted', updated_at = ?1 WHERE id = ?2",
                    params![now, sid],
                )?;
            }
            tx.commit()?;
            Ok(stale)
        })?;

        let mut out = Vec::with_capacity(rows.len());
        for (
            turn_id,
            input_id,
            output_id,
            session_id,
            user_input,
            side_json,
            error_message,
            started_at,
        ) in rows
        {
            let executed_side_effects: Vec<String> =
                serde_json::from_str(&side_json).unwrap_or_default();
            out.push(TurnRunRecord {
                turn_id,
                input_id,
                output_id,
                session_id,
                state: TurnState::Interrupted,
                user_input,
                executed_side_effects,
                error_message: error_message
                    .or_else(|| Some("Process terminated before turn completed".into())),
                started_at,
                updated_at: now.clone(),
            });
        }
        Ok(out)
    }

    pub fn list_recent_turn_runs(
        &self,
        session_id: Option<&str>,
        limit: usize,
    ) -> MemoryResult<Vec<TurnRunRecord>> {
        let limit = limit.clamp(1, 100) as i64;
        let sid_owned = session_id.map(|s| s.to_string());
        let rows = self.with_retry("list_recent_turn_runs", |conn| {
            let mut stmt = conn.prepare(
                "SELECT turn_id, input_id, output_id, session_id, state, user_input, side_effects_json, error_message, started_at, updated_at
                 FROM turn_runs
                 WHERE (?1 IS NULL OR session_id = ?1)
                 ORDER BY updated_at DESC LIMIT ?2",
            )?;
            let mapped = stmt.query_map(params![sid_owned, limit], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?,
                ))
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })?;

        Ok(rows
            .into_iter()
            .map(
                |(
                    turn_id,
                    input_id,
                    output_id,
                    session_id,
                    state_s,
                    user_input,
                    side_json,
                    error_message,
                    started_at,
                    updated_at,
                )| {
                    TurnRunRecord {
                        turn_id,
                        input_id,
                        output_id,
                        session_id,
                        state: parse_turn_state(&state_s),
                        user_input,
                        executed_side_effects: serde_json::from_str(&side_json).unwrap_or_default(),
                        error_message,
                        started_at,
                        updated_at,
                    }
                },
            )
            .collect())
    }

    // ---------- Durable Checkpoints ----------

    pub fn checkpoint_save(&self, cp: &FileCheckpoint) -> MemoryResult<()> {
        let now = Utc::now().to_rfc3339();
        self.with_retry("checkpoint_save", |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO checkpoints (id, session_id, path, existed_before, previous_content, timestamp, summary, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    cp.id,
                    cp.session_id,
                    cp.path,
                    cp.existed_before as i32,
                    cp.previous_content,
                    cp.timestamp,
                    cp.summary,
                    now
                ],
            )?;
            Ok(())
        })
    }

    pub fn checkpoint_delete(&self, id: &str) -> MemoryResult<()> {
        let id_owned = id.to_string();
        self.with_retry("checkpoint_delete", |conn| {
            conn.execute("DELETE FROM checkpoints WHERE id = ?1", params![id_owned])?;
            Ok(())
        })
    }

    pub fn checkpoint_list(&self, limit: usize) -> MemoryResult<Vec<FileCheckpoint>> {
        let limit = limit.clamp(1, 200) as i64;
        self.with_retry("checkpoint_list", |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, session_id, path, existed_before, previous_content, timestamp, summary
                 FROM checkpoints ORDER BY created_at ASC LIMIT ?1",
            )?;
            let mapped = stmt.query_map(params![limit], |r| {
                Ok(FileCheckpoint {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    path: r.get(2)?,
                    existed_before: r.get::<_, i32>(3)? != 0,
                    previous_content: r.get(4)?,
                    timestamp: r.get(5)?,
                    summary: r.get(6)?,
                })
            })?;
            let mut out = Vec::new();
            for r in mapped {
                out.push(r?);
            }
            Ok(out)
        })
    }
}

enum StoreOutcome {
    Existing(Box<MemoryEntry>),
    NewId(i64),
}

fn either_entry(e: MemoryEntry) -> StoreOutcome {
    StoreOutcome::Existing(Box::new(e))
}

fn either_id(id: i64) -> StoreOutcome {
    StoreOutcome::NewId(id)
}

fn normalize_scope(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return MemoryScope::Workspace.as_str().to_string();
    }
    if let Some(s) = MemoryScope::parse(trimmed) {
        return s.as_str().to_string();
    }
    trimmed.to_string()
}

fn estimate_rough_tokens(text: &str) -> usize {
    let mut ascii = 0usize;
    let mut non_ascii = 0usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            non_ascii += 1;
        }
    }
    (ascii / 3) + non_ascii + 1
}

fn parse_turn_state(s: &str) -> TurnState {
    match s.trim().to_ascii_lowercase().as_str() {
        "queued" => TurnState::Queued,
        "running" => TurnState::Running,
        "waiting_for_approval" => TurnState::WaitingForApproval,
        "executing_tool" | "tool_execution" => TurnState::ExecutingTool,
        "compacting" => TurnState::Compacting,
        "retrying" => TurnState::Retrying,
        "cancelling" => TurnState::Cancelling,
        "cancelled" => TurnState::Cancelled,
        "completed" => TurnState::Completed,
        "awaiting_user" => TurnState::AwaitingUser,
        "incomplete_response" => TurnState::IncompleteResponse,
        "failed" => TurnState::Failed,
        "interrupted" => TurnState::Interrupted,
        _ => TurnState::Idle,
    }
}

fn table_has_column(conn: &Connection, table: &str, col: &str) -> Result<bool, rusqlite::Error> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let name: String = r.get(1)?;
        if name.eq_ignore_ascii_case(col) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn create_pre_migration_backup(db_path: &Path, old_ver: i32) -> MemoryResult<Option<PathBuf>> {
    let meta = match std::fs::metadata(db_path) {
        Ok(m) if m.len() > 0 => m,
        _ => return Ok(None),
    };
    let _ = meta;
    let fname = db_path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let ts = Utc::now().format("%Y%m%d_%H%M%S");
    let bak = db_path.with_file_name(format!("{fname}.bak_v{old_ver}_{ts}"));
    std::fs::copy(db_path, &bak)?;
    Ok(Some(bak))
}

fn migrate_schema(conn: &mut Connection, db_path: &Path) -> MemoryResult<()> {
    let cur_ver: i32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| classify_sqlite_err("read_schema_version", e, 1))?;

    if cur_ver >= CURRENT_SCHEMA_VERSION {
        return Ok(());
    }

    // Back up pre-existing non-empty database before schema upgrade
    let has_existing_tables: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('memories', 'sessions')",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if has_existing_tables > 0 {
        if let Err(e) = create_pre_migration_backup(db_path, cur_ver) {
            warn!(error = %e, "could not write pre-migration backup");
        }
    }

    let tx = conn
        .transaction()
        .map_err(|e| classify_sqlite_err("migration_begin", e, 1))?;

    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS memories (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            scope TEXT NOT NULL DEFAULT 'global',
            category TEXT NOT NULL DEFAULT 'fact',
            title TEXT NOT NULL,
            content TEXT NOT NULL,
            tags_json TEXT NOT NULL DEFAULT '[]',
            importance INTEGER NOT NULL DEFAULT 5,
            pinned INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(
            title, content, tags_text, category,
            content='memories', content_rowid='id'
        );

        CREATE TRIGGER IF NOT EXISTS memories_ai AFTER INSERT ON memories BEGIN
            INSERT INTO memories_fts(rowid, title, content, tags_text, category)
            VALUES (new.id, new.title, new.content, new.tags_json, new.category);
        END;

        CREATE TRIGGER IF NOT EXISTS memories_ad AFTER DELETE ON memories BEGIN
            INSERT INTO memories_fts(memories_fts, rowid, title, content, tags_text, category)
            VALUES ('delete', old.id, old.title, old.content, old.tags_json, old.category);
        END;

        CREATE TRIGGER IF NOT EXISTS memories_au AFTER UPDATE ON memories BEGIN
            INSERT INTO memories_fts(memories_fts, rowid, title, content, tags_text, category)
            VALUES ('delete', old.id, old.title, old.content, old.tags_json, old.category);
            INSERT INTO memories_fts(rowid, title, content, tags_text, category)
            VALUES (new.id, new.title, new.content, new.tags_json, new.category);
        END;

        CREATE TABLE IF NOT EXISTS sessions (
            id TEXT PRIMARY KEY,
            title TEXT NOT NULL,
            workspace TEXT NOT NULL,
            messages_json TEXT NOT NULL DEFAULT '[]',
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS archived_messages (
            archive_id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL,
            msg_index INTEGER NOT NULL,
            role TEXT NOT NULL,
            message_json TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_archived_session ON archived_messages(session_id, msg_index);

        CREATE TABLE IF NOT EXISTS turn_runs (
            turn_id TEXT PRIMARY KEY,
            input_id TEXT NOT NULL DEFAULT '',
            output_id TEXT NOT NULL DEFAULT '',
            session_id TEXT NOT NULL,
            state TEXT NOT NULL,
            user_input TEXT NOT NULL,
            side_effects_json TEXT NOT NULL DEFAULT '[]',
            error_message TEXT,
            started_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_turn_runs_session ON turn_runs(session_id, updated_at);

        CREATE TABLE IF NOT EXISTS checkpoints (
            id TEXT PRIMARY KEY,
            session_id TEXT,
            path TEXT NOT NULL,
            existed_before INTEGER NOT NULL,
            previous_content TEXT,
            timestamp TEXT NOT NULL,
            summary TEXT NOT NULL,
            created_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS rag_documents (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            collection TEXT NOT NULL DEFAULT 'default',
            source_type TEXT NOT NULL DEFAULT 'note',
            source_uri TEXT NOT NULL UNIQUE,
            title TEXT NOT NULL,
            tags_json TEXT NOT NULL DEFAULT '[]',
            content_hash TEXT NOT NULL,
            char_count INTEGER NOT NULL DEFAULT 0,
            chunk_count INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_rag_docs_collection ON rag_documents(collection, updated_at);

        CREATE TABLE IF NOT EXISTS rag_chunks (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            doc_id INTEGER NOT NULL REFERENCES rag_documents(id) ON DELETE CASCADE,
            chunk_index INTEGER NOT NULL,
            section TEXT NOT NULL DEFAULT '',
            content TEXT NOT NULL,
            token_estimate INTEGER NOT NULL DEFAULT 0,
            embedding_blob BLOB,
            embedding_dim INTEGER NOT NULL DEFAULT 0,
            embedding_model TEXT NOT NULL DEFAULT 'local-hybrid-cjk-v1'
        );
        CREATE INDEX IF NOT EXISTS idx_rag_chunks_doc ON rag_chunks(doc_id, chunk_index);

        CREATE VIRTUAL TABLE IF NOT EXISTS rag_chunks_fts USING fts5(
            section, content,
            content='rag_chunks', content_rowid='id'
        );

        CREATE TRIGGER IF NOT EXISTS rag_chunks_ai AFTER INSERT ON rag_chunks BEGIN
            INSERT INTO rag_chunks_fts(rowid, section, content)
            VALUES (new.id, new.section, new.content);
        END;

        CREATE TRIGGER IF NOT EXISTS rag_chunks_ad AFTER DELETE ON rag_chunks BEGIN
            INSERT INTO rag_chunks_fts(rag_chunks_fts, rowid, section, content)
            VALUES ('delete', old.id, old.section, old.content);
        END;

        CREATE TRIGGER IF NOT EXISTS rag_chunks_au AFTER UPDATE ON rag_chunks BEGIN
            INSERT INTO rag_chunks_fts(rag_chunks_fts, rowid, section, content)
            VALUES ('delete', old.id, old.section, old.content);
            INSERT INTO rag_chunks_fts(rowid, section, content)
            VALUES (new.id, new.section, new.content);
        END;
        ",
    )
    .map_err(|e| MemoryError::MigrationFailed {
        from: cur_ver,
        to: CURRENT_SCHEMA_VERSION,
        message: e.to_string(),
    })?;

    // v2 additive columns (idempotent for existing v0.1.0 DBs)
    let memory_cols = [
        ("source", "TEXT NOT NULL DEFAULT 'agent'"),
        ("confidence", "REAL NOT NULL DEFAULT 1.0"),
        ("last_accessed", "TEXT"),
        ("superseded_by", "INTEGER"),
        ("expires_at", "TEXT"),
    ];
    for (col, ddl) in memory_cols {
        let present =
            table_has_column(&tx, "memories", col).map_err(|e| MemoryError::MigrationFailed {
                from: cur_ver,
                to: CURRENT_SCHEMA_VERSION,
                message: e.to_string(),
            })?;
        if !present {
            tx.execute(&format!("ALTER TABLE memories ADD COLUMN {col} {ddl}"), [])
                .map_err(|e| MemoryError::MigrationFailed {
                    from: cur_ver,
                    to: CURRENT_SCHEMA_VERSION,
                    message: e.to_string(),
                })?;
        }
    }

    let session_cols = [
        ("summary_json", "TEXT"),
        ("summary_version", "INTEGER NOT NULL DEFAULT 0"),
        ("turn_state", "TEXT NOT NULL DEFAULT 'idle'"),
    ];
    for (col, ddl) in session_cols {
        let present =
            table_has_column(&tx, "sessions", col).map_err(|e| MemoryError::MigrationFailed {
                from: cur_ver,
                to: CURRENT_SCHEMA_VERSION,
                message: e.to_string(),
            })?;
        if !present {
            tx.execute(&format!("ALTER TABLE sessions ADD COLUMN {col} {ddl}"), [])
                .map_err(|e| MemoryError::MigrationFailed {
                    from: cur_ver,
                    to: CURRENT_SCHEMA_VERSION,
                    message: e.to_string(),
                })?;
        }
    }

    // v4 additive columns & tables (Sept Knowledge & Skill Architecture v1.0)
    let mem_v4_cols = [("layer", "TEXT NOT NULL DEFAULT 'semantic'")];
    for (col, ddl) in mem_v4_cols {
        let present =
            table_has_column(&tx, "memories", col).map_err(|e| MemoryError::MigrationFailed {
                from: cur_ver,
                to: CURRENT_SCHEMA_VERSION,
                message: e.to_string(),
            })?;
        if !present {
            tx.execute(&format!("ALTER TABLE memories ADD COLUMN {col} {ddl}"), [])
                .map_err(|e| MemoryError::MigrationFailed {
                    from: cur_ver,
                    to: CURRENT_SCHEMA_VERSION,
                    message: e.to_string(),
                })?;
        }
    }

    let rag_doc_v4_cols = [
        ("workspace", "TEXT NOT NULL DEFAULT ''"),
        ("owner", "TEXT NOT NULL DEFAULT 'user'"),
        ("visibility", "TEXT NOT NULL DEFAULT 'workspace'"),
        ("summary", "TEXT NOT NULL DEFAULT ''"),
        (
            "trust_status",
            "TEXT NOT NULL DEFAULT 'untrusted_reference'",
        ),
        ("expires_at", "TEXT"),
        ("revision", "INTEGER NOT NULL DEFAULT 1"),
        ("access_count", "INTEGER NOT NULL DEFAULT 0"),
        ("last_accessed_at", "TEXT"),
        ("is_summary", "INTEGER NOT NULL DEFAULT 0"),
    ];
    for (col, ddl) in rag_doc_v4_cols {
        let present = table_has_column(&tx, "rag_documents", col).map_err(|e| {
            MemoryError::MigrationFailed {
                from: cur_ver,
                to: CURRENT_SCHEMA_VERSION,
                message: e.to_string(),
            }
        })?;
        if !present {
            tx.execute(
                &format!("ALTER TABLE rag_documents ADD COLUMN {col} {ddl}"),
                [],
            )
            .map_err(|e| MemoryError::MigrationFailed {
                from: cur_ver,
                to: CURRENT_SCHEMA_VERSION,
                message: e.to_string(),
            })?;
        }
    }

    // v5 additive columns: turn_runs input/output correlation ids.
    // table_has_column keeps this idempotent for fresh databases (whose
    // CREATE TABLE above already includes both columns) and for any
    // database that somehow already has them.
    for (col, ddl) in [
        ("input_id", "TEXT NOT NULL DEFAULT ''"),
        ("output_id", "TEXT NOT NULL DEFAULT ''"),
    ] {
        let present =
            table_has_column(&tx, "turn_runs", col).map_err(|e| MemoryError::MigrationFailed {
                from: cur_ver,
                to: CURRENT_SCHEMA_VERSION,
                message: e.to_string(),
            })?;
        if !present {
            tx.execute(&format!("ALTER TABLE turn_runs ADD COLUMN {col} {ddl}"), [])
                .map_err(|e| MemoryError::MigrationFailed {
                    from: cur_ver,
                    to: CURRENT_SCHEMA_VERSION,
                    message: e.to_string(),
                })?;
        }
    }

    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS rag_sources (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            source_uri TEXT NOT NULL UNIQUE,
            source_type TEXT NOT NULL DEFAULT 'note',
            workspace TEXT NOT NULL DEFAULT '',
            trust_status TEXT NOT NULL DEFAULT 'untrusted_reference',
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS rag_revisions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            doc_id INTEGER NOT NULL REFERENCES rag_documents(id) ON DELETE CASCADE,
            revision INTEGER NOT NULL,
            content_hash TEXT NOT NULL,
            summary TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_rag_revisions_doc ON rag_revisions(doc_id, revision);

        CREATE TABLE IF NOT EXISTS rag_entities (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            doc_id INTEGER NOT NULL REFERENCES rag_documents(id) ON DELETE CASCADE,
            name TEXT NOT NULL,
            entity_type TEXT NOT NULL DEFAULT 'symbol',
            summary TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_rag_entities_doc ON rag_entities(doc_id);
        CREATE INDEX IF NOT EXISTS idx_rag_entities_name ON rag_entities(name);

        CREATE TABLE IF NOT EXISTS rag_relations (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            doc_id INTEGER NOT NULL REFERENCES rag_documents(id) ON DELETE CASCADE,
            from_entity TEXT NOT NULL,
            relation_type TEXT NOT NULL,
            to_entity TEXT NOT NULL,
            created_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_rag_relations_doc ON rag_relations(doc_id);

        CREATE TABLE IF NOT EXISTS rag_chunk_embeddings (
            chunk_id INTEGER NOT NULL REFERENCES rag_chunks(id) ON DELETE CASCADE,
            model TEXT NOT NULL,
            dim INTEGER NOT NULL,
            embedding_blob BLOB NOT NULL,
            created_at TEXT NOT NULL,
            PRIMARY KEY (chunk_id, model)
        );

        CREATE TABLE IF NOT EXISTS experiences (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            workspace TEXT NOT NULL DEFAULT '',
            task TEXT NOT NULL,
            goal TEXT NOT NULL,
            initial_state TEXT NOT NULL DEFAULT '',
            constraints_text TEXT NOT NULL DEFAULT '',
            selected_tools_json TEXT NOT NULL DEFAULT '[]',
            applied_method TEXT NOT NULL DEFAULT '',
            error_text TEXT NOT NULL DEFAULT '',
            error_signature TEXT NOT NULL DEFAULT '',
            root_cause TEXT NOT NULL DEFAULT '',
            fix_text TEXT NOT NULL DEFAULT '',
            verification TEXT NOT NULL DEFAULT '',
            result_text TEXT NOT NULL DEFAULT '',
            execution_time_ms INTEGER NOT NULL DEFAULT 0,
            token_usage INTEGER NOT NULL DEFAULT 0,
            user_feedback TEXT NOT NULL DEFAULT '',
            reusability REAL NOT NULL DEFAULT 0.5,
            status TEXT NOT NULL DEFAULT 'proposed',
            repeat_count INTEGER NOT NULL DEFAULT 1,
            embedding_blob BLOB,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_experiences_ws_status ON experiences(workspace, status);
        CREATE INDEX IF NOT EXISTS idx_experiences_err_sig ON experiences(workspace, error_signature);

        CREATE TABLE IF NOT EXISTS attachments_registry (
            attachment_id TEXT PRIMARY KEY,
            session_id TEXT NOT NULL DEFAULT '',
            workspace TEXT NOT NULL DEFAULT '',
            filename TEXT NOT NULL,
            stored_name TEXT NOT NULL,
            sha256 TEXT NOT NULL,
            mime_type TEXT NOT NULL DEFAULT '',
            detected_signature TEXT NOT NULL DEFAULT '',
            size_bytes INTEGER NOT NULL DEFAULT 0,
            version INTEGER NOT NULL DEFAULT 1,
            status TEXT NOT NULL DEFAULT 'ready',
            analysis_summary TEXT NOT NULL DEFAULT '',
            created_at TEXT NOT NULL,
            expires_at TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_attachments_sha ON attachments_registry(workspace, sha256);
        ",
    )
    .map_err(|e| MemoryError::MigrationFailed {
        from: cur_ver,
        to: CURRENT_SCHEMA_VERSION,
        message: e.to_string(),
    })?;

    tx.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION)
        .map_err(|e| MemoryError::MigrationFailed {
            from: cur_ver,
            to: CURRENT_SCHEMA_VERSION,
            message: e.to_string(),
        })?;

    tx.commit().map_err(|e| MemoryError::MigrationFailed {
        from: cur_ver,
        to: CURRENT_SCHEMA_VERSION,
        message: e.to_string(),
    })?;
    Ok(())
}

fn row_to_memory(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryEntry> {
    let tags_json: String = row.get(5)?;
    let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
    let created_s: String = row.get(8)?;
    let updated_s: String = row.get(9)?;
    let created_at = DateTime::parse_from_rfc3339(&created_s)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    let updated_at = DateTime::parse_from_rfc3339(&updated_s)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    let source: String = row.get::<_, Option<String>>(10)?.unwrap_or_default();
    let confidence: f32 = row.get::<_, Option<f64>>(11)?.unwrap_or(1.0) as f32;
    let last_accessed = row
        .get::<_, Option<String>>(12)?
        .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
        .map(|d| d.with_timezone(&Utc));
    let superseded_by: Option<i64> = row.get(13)?;
    let expires_at = row
        .get::<_, Option<String>>(14)?
        .and_then(|s| DateTime::parse_from_rfc3339(&s).ok())
        .map(|d| d.with_timezone(&Utc));
    let layer: String = row
        .get::<_, Option<String>>(15)
        .unwrap_or(None)
        .unwrap_or_else(|| "semantic".to_string());

    Ok(MemoryEntry {
        id: row.get(0)?,
        scope: row.get(1)?,
        layer,
        category: row.get(2)?,
        title: row.get(3)?,
        content: row.get(4)?,
        tags,
        importance: row.get(6)?,
        pinned: row.get::<_, i32>(7)? != 0,
        created_at,
        updated_at,
        source,
        confidence,
        last_accessed,
        superseded_by,
        expires_at,
    })
}

/// Discovers project-local instructions (`AGENTS.md`, `CLAUDE.md`, `.nine-agent/rules.md`, skills).
pub fn load_workspace_rules(workspace: &Path) -> String {
    let candidates = [
        workspace.join("AGENTS.md"),
        workspace.join("CLAUDE.md"),
        workspace.join(".nine-agent").join("rules.md"),
    ];
    let mut sections = Vec::new();
    for p in candidates {
        if let Ok(text) = std::fs::read_to_string(&p) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                let clipped: String = trimmed.chars().take(6000).collect();
                sections.push(format!(
                    "### Workspace Rule ({})\n{}",
                    p.file_name().unwrap_or_default().to_string_lossy(),
                    clipped
                ));
            }
        }
    }
    let skills_dir = workspace.join(".nine-agent").join("skills");
    if let Ok(entries) = std::fs::read_dir(&skills_dir) {
        let mut skill_names = Vec::new();
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().and_then(|s| s.to_str()) == Some("md") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    skill_names.push(format!("- `{}` ({})", stem, path.display()));
                }
            }
        }
        skill_names.sort();
        if !skill_names.is_empty() {
            sections.push(format!(
                "### Available Local Skills\n{}",
                skill_names.join("\n")
            ));
        }
    }
    sections.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("nine_mem_{tag}_{}", uuid::Uuid::new_v4().simple()))
    }

    #[test]
    fn test_memory_crud_dedup_supersede_and_japanese_search() {
        let dir = temp_dir("crud");
        let store = AgentStore::open(dir.join("agent.db")).unwrap();

        let mut req = MemoryCreate::new(
            "proj_a",
            "decision",
            "NINE-Core Tensor Split",
            "RTX 4070 Ti SUPER と RTX 3060 では 65:35 の並列分割が最速",
        );
        req.tags = vec!["gpu".into(), "nine-core".into()];
        req.importance = 9;
        req.pinned = true;
        req.source = "benchmark".into();

        let e1 = store.memory_store(req.clone()).unwrap();
        assert!(e1.id > 0);

        // Identical store deduplicates (updates same ID)
        let e1_dup = store.memory_store(req.clone()).unwrap();
        assert_eq!(e1_dup.id, e1.id);

        // Updated content supersedes old entry so outdated spec is not returned
        req.content = "更新後: 70:30 を検証したが 65:35 が依然最速".into();
        let e2 = store.memory_store(req).unwrap();
        assert_ne!(e2.id, e1.id);
        assert_eq!(store.memory_count().unwrap(), 1);

        let hits_ja = store
            .memory_search("更新後", Some("proj_a"), None, 10)
            .unwrap();
        assert_eq!(hits_ja.len(), 1);
        assert_eq!(hits_ja[0].id, e2.id);

        // Scope isolation: proj_b must NOT see proj_a memories
        let isolated = store
            .memory_search("更新後", Some("proj_b"), None, 10)
            .unwrap();
        assert!(isolated.is_empty());

        // Expired memory is excluded
        let mut exp_req = MemoryCreate::new("proj_a", "fact", "ExpiredNote", "一時メモ");
        exp_req.expires_at = Some(Utc::now() - chrono::Duration::seconds(60));
        store.memory_store(exp_req).unwrap();
        let exp_hits = store
            .memory_search("一時メモ", Some("proj_a"), None, 10)
            .unwrap();
        assert!(exp_hits.is_empty());

        assert!(store.memory_delete(e2.id).unwrap());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn test_session_roundtrip_and_corruption_detection() {
        let dir = temp_dir("sess");
        let db = dir.join("agent.db");
        let store = AgentStore::open(&db).unwrap();
        let msgs = vec![
            ChatMessage::user("hello"),
            ChatMessage::assistant(Some("world".into()), None, None),
        ];
        store
            .session_save(&SessionSaveRecord {
                id: "s1",
                title: "Demo",
                workspace: "C:\\ws",
                messages: &msgs,
                summary_json: Some("{\"v\":1}"),
                summary_version: 1,
                turn_state: TurnState::Completed,
            })
            .unwrap();
        let loaded = store.session_load("s1").unwrap().unwrap();
        assert_eq!(loaded.messages.len(), 2);
        assert_eq!(loaded.summary.summary_version, 1);
        assert_eq!(loaded.summary_json.as_deref(), Some("{\"v\":1}"));

        // Inject corrupt JSON directly into SQLite and confirm explicit CorruptedData error
        {
            let raw = Connection::open(&db).unwrap();
            raw.execute(
                "UPDATE sessions SET messages_json = '{not valid json' WHERE id = 's1'",
                [],
            )
            .unwrap();
        }
        let err = store.session_load("s1").unwrap_err();
        assert!(
            matches!(err, MemoryError::CorruptedData { .. }),
            "expected CorruptedData, got {err:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn test_v1_migration_creates_backup_and_preserves_data() {
        let dir = temp_dir("migrate");
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("legacy.db");

        // Create legacy v0.1.0 schema (user_version=0) with existing memory + session
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE memories (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    scope TEXT NOT NULL DEFAULT 'global',
                    category TEXT NOT NULL DEFAULT 'fact',
                    title TEXT NOT NULL,
                    content TEXT NOT NULL,
                    tags_json TEXT NOT NULL DEFAULT '[]',
                    importance INTEGER NOT NULL DEFAULT 5,
                    pinned INTEGER NOT NULL DEFAULT 0,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE sessions (
                    id TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    workspace TEXT NOT NULL,
                    messages_json TEXT NOT NULL DEFAULT '[]',
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                INSERT INTO memories (scope, category, title, content, tags_json, importance, pinned, created_at, updated_at)
                VALUES ('global', 'fact', 'LegacyRule', 'Preserve this memory', '[]', 8, 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
                INSERT INTO sessions (id, title, workspace, messages_json, created_at, updated_at)
                VALUES ('legacy_s1', 'Old Chat', 'ws', '[]', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');",
            )
            .unwrap();
        }

        let store = AgentStore::open(&db).unwrap();
        let health = store.integrity_check().unwrap();
        assert!(health.integrity_ok);
        assert_eq!(health.schema_version, CURRENT_SCHEMA_VERSION);
        assert!(health.backup_count >= 1, "expected pre-migration backup");
        assert_eq!(health.memory_count, 1);
        assert_eq!(health.session_count, 1);

        let pinned = store.memory_pinned("any_ws", 10).unwrap();
        assert_eq!(pinned.len(), 1);
        assert_eq!(pinned[0].title, "LegacyRule");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn test_v4_migration_adds_turn_run_input_output_columns() {
        // Regression: input_id/output_id were added to the migration body
        // without bumping CURRENT_SCHEMA_VERSION past 4, so existing v4
        // databases early-returned and every turn_run write/read failed
        // with "table turn_runs has no column named input_id".
        let dir = temp_dir("migrate_v4");
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("v4.db");

        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE memories (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    scope TEXT NOT NULL DEFAULT 'global',
                    category TEXT NOT NULL DEFAULT 'fact',
                    title TEXT NOT NULL,
                    content TEXT NOT NULL,
                    tags_json TEXT NOT NULL DEFAULT '[]',
                    importance INTEGER NOT NULL DEFAULT 5,
                    pinned INTEGER NOT NULL DEFAULT 0,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE sessions (
                    id TEXT PRIMARY KEY,
                    title TEXT NOT NULL,
                    workspace TEXT NOT NULL,
                    messages_json TEXT NOT NULL DEFAULT '[]',
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE turn_runs (
                    turn_id TEXT PRIMARY KEY,
                    session_id TEXT NOT NULL,
                    state TEXT NOT NULL,
                    user_input TEXT NOT NULL,
                    side_effects_json TEXT NOT NULL DEFAULT '[]',
                    error_message TEXT,
                    started_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                INSERT INTO turn_runs (turn_id, session_id, state, user_input, side_effects_json, error_message, started_at, updated_at)
                VALUES ('turn_legacy', 'sess_legacy', 'completed', 'legacy input', '[]', NULL, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
                PRAGMA user_version = 4;",
            )
            .unwrap();
        }

        let store = AgentStore::open(&db).unwrap();
        let health = store.integrity_check().unwrap();
        assert!(health.integrity_ok);
        assert_eq!(health.schema_version, CURRENT_SCHEMA_VERSION);
        assert!(health.backup_count >= 1, "expected pre-migration backup");

        // Pre-existing row survives; new columns default to ''.
        let runs = store.list_recent_turn_runs(None, 10).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].turn_id, "turn_legacy");
        assert_eq!(runs[0].input_id, "");
        assert_eq!(runs[0].output_id, "");

        // Writes that previously failed now succeed.
        store
            .turn_run_upsert(&TurnRunRecord {
                turn_id: "turn_new".into(),
                input_id: "input_new".into(),
                output_id: "output_new".into(),
                session_id: "sess_legacy".into(),
                state: TurnState::Completed,
                user_input: "new input".into(),
                executed_side_effects: vec![],
                error_message: None,
                started_at: Utc::now().to_rfc3339(),
                updated_at: Utc::now().to_rfc3339(),
            })
            .unwrap();
        drop(store);

        // Reopening is idempotent: no duplicate-column error, data intact.
        let store = AgentStore::open(&db).unwrap();
        let runs = store.list_recent_turn_runs(None, 10).unwrap();
        assert_eq!(runs.len(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn test_db_lock_retry_and_readonly_error_reporting() {
        let dir = temp_dir("faults");
        let db = dir.join("faults.db");
        let store = AgentStore::open(&db).unwrap();

        // 1. Read-only connection fault injection via PRAGMA query_only = ON
        {
            let guard = store.conn.lock().unwrap();
            guard.execute_batch("PRAGMA query_only = ON;").unwrap();
        }
        let ro_err = store
            .memory_store(MemoryCreate::new("global", "fact", "ShouldFail", "ro"))
            .unwrap_err();
        assert!(
            matches!(ro_err, MemoryError::ReadOnly { .. }),
            "expected ReadOnly error, got {ro_err:?}"
        );
        {
            let guard = store.conn.lock().unwrap();
            guard.execute_batch("PRAGMA query_only = OFF;").unwrap();
        }

        // 2. Exclusive lock contention from another connection triggers Busy error
        let blocker = Connection::open(&db).unwrap();
        blocker.execute_batch("BEGIN EXCLUSIVE;").unwrap();
        {
            // Shorten busy_timeout for fast deterministic test
            let guard = store.conn.lock().unwrap();
            guard.busy_timeout(Duration::from_millis(20)).unwrap();
        }
        let busy_err = store
            .memory_store(MemoryCreate::new("global", "fact", "Blocked", "busy"))
            .unwrap_err();
        assert!(
            matches!(busy_err, MemoryError::Busy { .. }) && busy_err.is_retryable(),
            "expected retryable Busy error, got {busy_err:?}"
        );
        blocker.execute_batch("ROLLBACK;").unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn test_interrupted_turn_recovery_and_archive_roundtrip() {
        let dir = temp_dir("recovery");
        let store = AgentStore::open(dir.join("rec.db")).unwrap();

        let rec = TurnRunRecord {
            turn_id: "turn_crash1".into(),
            input_id: "input_crash1".into(),
            output_id: "output_crash1".into(),
            session_id: "sess_1".into(),
            state: TurnState::ExecutingTool,
            user_input: "edit main.rs".into(),
            executed_side_effects: vec!["write_file:main.rs".into()],
            error_message: None,
            started_at: Utc::now().to_rfc3339(),
            updated_at: Utc::now().to_rfc3339(),
        };
        // Regression: recover must mark the *session* interrupted too.
        // input_id/output_id sit between turn_id and session_id in the
        // SELECT, so destructuring the 2nd field as sid silently updated
        // sessions WHERE id = input_id (no match) and left the session
        // in executing_tool.
        store
            .session_save(&SessionSaveRecord {
                id: "sess_1",
                title: "Crash",
                workspace: "C:\\ws",
                messages: &[],
                summary_json: None,
                summary_version: 0,
                turn_state: TurnState::ExecutingTool,
            })
            .unwrap();
        store.turn_run_upsert(&rec).unwrap();

        let recovered = store.recover_interrupted_turns().unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].state, TurnState::Interrupted);
        assert_eq!(
            recovered[0].executed_side_effects,
            vec!["write_file:main.rs"]
        );

        assert_eq!(recovered[0].session_id, "sess_1");
        assert_eq!(recovered[0].input_id, "input_crash1");
        assert_eq!(recovered[0].output_id, "output_crash1");
        let sess = store.session_load("sess_1").unwrap().unwrap();
        assert_eq!(sess.summary.turn_state, TurnState::Interrupted);

        // Second recovery finds 0 stale turns
        assert!(store.recover_interrupted_turns().unwrap().is_empty());

        // Archive & retrieve original message verbatim
        store
            .archive_messages(
                "sess_1",
                &[(
                    "arch_001".into(),
                    0,
                    ChatMessage::user("重要な原文データ 12345"),
                )],
            )
            .unwrap();
        let got = store.get_archived_message("arch_001").unwrap().unwrap();
        assert_eq!(
            got.message.content.as_deref(),
            Some("重要な原文データ 12345")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn test_rag_ingest_dedup_japanese_and_english_hybrid_search() {
        let dir = temp_dir("rag_store");
        let store = AgentStore::open(dir.join("rag.db")).unwrap();

        let doc1 = RagDocInput {
            collection: "blender-notes".into(),
            source_type: "web".into(),
            source_uri: "https://example.org/blender-qa".into(),
            title: "Blender 多様体メッシュ修復ガイド".into(),
            content: "# 多様体チェック\n\nブーリアン演算の後は非多様体エッジや法線反転が起きやすいため、bmesh で重複頂点マージと外側法線再計算を実施する。\n\n## エクスポート設定\n\n3Dプリント向けには STL または GLB を出力する前にスケール適用（apply_scale）を完了させる。".into(),
            tags: vec!["blender".into(), "3d".into()],
            chunk_size: Some(260),
            chunk_overlap: Some(40),
        };
        let out1 = store.rag_upsert_document(doc1.clone()).unwrap();
        assert_eq!(out1.status, "created");
        assert!(out1.chunk_count >= 1);

        // Re-ingesting identical document must be skipped as unchanged
        let out_dup = store.rag_upsert_document(doc1.clone()).unwrap();
        assert_eq!(out_dup.status, "unchanged");
        assert_eq!(out_dup.doc_id, out1.doc_id);

        // Second document in another collection
        let doc2 = RagDocInput {
            collection: "rust-async".into(),
            source_type: "local_file".into(),
            source_uri: "docs/websocket.md".into(),
            title: "Axum WebSocket Lag Recovery".into(),
            content: "# Broadcast Lag\n\nWhen tokio::sync::broadcast returns RecvError::Lagged, replay missed envelopes from a bounded ring buffer rather than closing the socket.".into(),
            tags: vec!["rust".into(), "ws".into()],
            chunk_size: None,
            chunk_overlap: None,
        };
        let out2 = store.rag_upsert_document(doc2).unwrap();
        assert_eq!(out2.status, "created");

        // Japanese hybrid search finds the exact relevant section even without spaces!
        let ja_hits = store
            .rag_search("非多様体エッジの法線反転修復", None, None, 5)
            .unwrap();
        assert!(!ja_hits.is_empty(), "expected Japanese RAG hits");
        assert_eq!(ja_hits[0].doc_id, out1.doc_id);
        assert_eq!(ja_hits[0].collection, "blender-notes");

        // English technical search finds Rust WebSocket chunk
        let en_hits = store
            .rag_search("RecvError Lagged ring buffer replay", None, None, 5)
            .unwrap();
        assert!(!en_hits.is_empty());
        assert_eq!(en_hits[0].doc_id, out2.doc_id);

        // Collection filter isolates results cleanly
        let filtered = store
            .rag_search("Lagged", Some("blender-notes"), None, 5)
            .unwrap();
        assert!(filtered.iter().all(|h| h.collection == "blender-notes"));

        // Updating document replaces chunks cleanly
        let mut doc1_upd = doc1;
        doc1_upd
            .content
            .push_str("\n\n## 追加メモ\n\nOptiX デノイザーを有効にすると高速。");
        let upd = store.rag_upsert_document(doc1_upd).unwrap();
        assert_eq!(upd.status, "updated");
        let optix_hits = store.rag_search("OptiX デノイザー", None, None, 3).unwrap();
        assert!(!optix_hits.is_empty());

        let stats = store.rag_stats().unwrap();
        assert_eq!(stats.document_count, 2);
        assert_eq!(stats.collections.len(), 2);

        assert!(store.rag_delete_document(out2.doc_id).unwrap());
        assert_eq!(store.rag_document_count().unwrap(), 1);
        assert_eq!(store.rag_delete_collection("blender-notes").unwrap(), 1);
        assert_eq!(store.rag_document_count().unwrap(), 0);

        let _ = std::fs::remove_dir_all(dir);
    }
}
