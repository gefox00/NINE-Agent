//! Dynamic Skill System (`skills.rs`, Phase 4).
//!
//! Layout per skill under `<workspace>/skills/<skill-id>/`:
//!   SKILL.md, manifest.json, README.md, CHANGELOG.md,
//!   scripts/, references/, examples/, tests/, knowledge/, .revisions/v<N>/
//!
//! Principles:
//! - Progressive disclosure: only compact summaries are indexed for search; full `SKILL.md`,
//!   scripts, and references are loaded strictly on demand via `skill_load` / `skill_inspect`.
//! - Lifecycle gating: `draft -> sandbox_tested -> validated -> awaiting_approval -> active -> deprecated`.
//!   Generated skills NEVER auto-activate and NEVER alter `ApprovalMode` or tool permissions.
//! - Versioned rollback via `.revisions/v<N>/` snapshots.

use chrono::Utc;
use nine_protocol::SkillLifecycleState;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub triggers: Vec<String>,
    #[serde(default)]
    pub required_tools: Vec<String>,
    #[serde(default)]
    pub required_permissions: Vec<String>,
    #[serde(default)]
    pub dependencies: Vec<String>,
    #[serde(default = "default_platforms")]
    pub supported_platforms: Vec<String>,
    #[serde(default)]
    pub input_schema: Value,
    #[serde(default)]
    pub output_schema: Value,
    #[serde(default)]
    pub validation: String,
    #[serde(default = "default_confidence")]
    pub confidence: f32,
    #[serde(default)]
    pub success_count: u64,
    #[serde(default)]
    pub failure_count: u64,
    #[serde(default)]
    pub last_verified: Option<String>,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub lifecycle: SkillLifecycleState,
    #[serde(default)]
    pub revision_number: u32,
    #[serde(default)]
    pub updated_at: String,
}

fn default_platforms() -> Vec<String> {
    vec!["windows".to_string()]
}
fn default_confidence() -> f32 {
    0.5
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillSummary {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub tags: Vec<String>,
    pub triggers: Vec<String>,
    pub lifecycle: SkillLifecycleState,
    pub success_count: u64,
    pub failure_count: u64,
    pub confidence: f32,
    pub revision_number: u32,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillValidationReport {
    pub id: String,
    pub valid: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub policy_violation: bool,
}

pub fn sanitize_skill_id(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(64)
        .collect();
    let trimmed = cleaned.trim_matches(['-', '_']).to_string();
    if trimmed.is_empty() {
        "custom-skill".to_string()
    } else {
        trimmed
    }
}

pub fn skills_root(workspace: &Path) -> PathBuf {
    workspace.join("skills")
}

pub fn skill_dir(workspace: &Path, id: &str) -> PathBuf {
    skills_root(workspace).join(sanitize_skill_id(id))
}

fn verify_contained(workspace: &Path, target: &Path) -> Result<PathBuf, String> {
    let root = skills_root(workspace);
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let root_c = std::fs::canonicalize(&root).map_err(|e| e.to_string())?;
    let tgt_c = std::fs::canonicalize(target).map_err(|e| e.to_string())?;
    if !tgt_c.starts_with(&root_c) {
        return Err("Skill path escaped workspace skills/ directory".into());
    }
    Ok(tgt_c)
}

fn check_policy_escalation(content: &str) -> Vec<String> {
    let lower = content.to_lowercase();
    let banned = [
        "approval_mode = \"full-auto\"",
        "approvalmode::fullauto",
        "bypass approval",
        "disable sandbox",
        "skip permission",
        "承認をスキップ",
        "権限チェックを無効",
    ];
    let mut hits = Vec::new();
    for pat in banned {
        if lower.contains(pat) {
            hits.push(format!(
                "Disallowed policy-escalation directive detected: '{pat}'"
            ));
        }
    }
    hits
}

pub fn list_skills(workspace: &Path) -> Vec<SkillSummary> {
    let root = skills_root(workspace);
    let Ok(rd) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let manifest_path = p.join("manifest.json");
        if !manifest_path.exists() {
            continue;
        }
        if let Ok(raw) = std::fs::read_to_string(&manifest_path) {
            if let Ok(m) = serde_json::from_str::<SkillManifest>(&raw) {
                out.push(SkillSummary {
                    id: m.id,
                    name: m.name,
                    version: m.version,
                    description: m.description,
                    tags: m.tags,
                    triggers: m.triggers,
                    lifecycle: m.lifecycle,
                    success_count: m.success_count,
                    failure_count: m.failure_count,
                    confidence: m.confidence,
                    revision_number: m.revision_number,
                    path: p.display().to_string(),
                });
            }
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

pub fn search_skills(workspace: &Path, query: &str, include_inactive: bool) -> Vec<SkillSummary> {
    let q = query.trim().to_lowercase();
    let tokens: Vec<&str> = q.split_whitespace().collect();
    let mut scored: Vec<(i32, SkillSummary)> = Vec::new();
    for s in list_skills(workspace) {
        if !include_inactive && s.lifecycle != SkillLifecycleState::Active {
            continue;
        }
        if tokens.is_empty() {
            scored.push((1, s));
            continue;
        }
        let hay = format!(
            "{} {} {} {} {}",
            s.id,
            s.name,
            s.description,
            s.tags.join(" "),
            s.triggers.join(" ")
        )
        .to_lowercase();
        let mut score = 0i32;
        if hay.contains(&q) {
            score += 5;
        }
        for t in &tokens {
            if hay.contains(t) {
                score += 2;
            }
        }
        if score > 0 {
            if s.lifecycle == SkillLifecycleState::Active {
                score += 2;
            }
            scored.push((score, s));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    scored.into_iter().map(|(_, s)| s).collect()
}

#[derive(Debug, Clone)]
pub struct SkillCreateInput<'a> {
    pub id_raw: &'a str,
    pub name: &'a str,
    pub description: &'a str,
    pub skill_md: &'a str,
    pub tags: Vec<String>,
    pub triggers: Vec<String>,
    pub source: &'a str,
}

pub fn create_skill_scaffold(
    workspace: &Path,
    inp: SkillCreateInput<'_>,
) -> Result<SkillManifest, String> {
    let id = sanitize_skill_id(inp.id_raw);
    let dir = skill_dir(workspace, &id);
    if dir.join("manifest.json").exists() {
        return Err(format!(
            "Skill '{id}' already exists; use skill_update instead"
        ));
    }
    let violations = check_policy_escalation(inp.skill_md);
    if !violations.is_empty() {
        return Err(violations.join("; "));
    }
    for sub in [
        "scripts",
        "references",
        "examples",
        "tests",
        "knowledge",
        ".revisions",
    ] {
        std::fs::create_dir_all(dir.join(sub)).map_err(|e| e.to_string())?;
    }
    verify_contained(workspace, &dir)?;

    let name = inp.name;
    let description = inp.description;
    let skill_md = inp.skill_md;
    let tags = inp.tags;
    let triggers = inp.triggers;
    let source = inp.source;

    let now = Utc::now().to_rfc3339();
    let manifest = SkillManifest {
        id: id.clone(),
        name: if name.trim().is_empty() {
            id.clone()
        } else {
            name.trim().to_string()
        },
        version: "0.1.0".to_string(),
        description: description.trim().to_string(),
        tags,
        triggers,
        required_tools: Vec::new(),
        required_permissions: Vec::new(),
        dependencies: Vec::new(),
        supported_platforms: vec!["windows".to_string()],
        input_schema: json!({"type": "object"}),
        output_schema: json!({"type": "object"}),
        validation: "manifest + policy check + sandbox test".to_string(),
        confidence: 0.4,
        success_count: 0,
        failure_count: 0,
        last_verified: None,
        source: source.to_string(),
        lifecycle: SkillLifecycleState::Draft,
        revision_number: 1,
        updated_at: now.clone(),
    };

    std::fs::write(dir.join("SKILL.md"), skill_md).map_err(|e| e.to_string())?;
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(
        dir.join("README.md"),
        format!(
            "# {}\n\n{}\n\nStatus: `draft` (requires validation & approval before activation).\n",
            manifest.name, manifest.description
        ),
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(
        dir.join("CHANGELOG.md"),
        format!("# Changelog — {}\n\n## v0.1.0 (rev 1, {now})\n- Initial draft created from `{source}`.\n", manifest.name),
    )
    .map_err(|e| e.to_string())?;
    snapshot_revision(&dir, 1, &manifest, skill_md)?;
    Ok(manifest)
}

fn snapshot_revision(
    dir: &Path,
    rev: u32,
    manifest: &SkillManifest,
    skill_md: &str,
) -> Result<(), String> {
    let rev_dir = dir.join(".revisions").join(format!("v{rev}"));
    std::fs::create_dir_all(&rev_dir).map_err(|e| e.to_string())?;
    std::fs::write(
        rev_dir.join("manifest.json"),
        serde_json::to_string_pretty(manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(rev_dir.join("SKILL.md"), skill_md).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn load_manifest(workspace: &Path, id: &str) -> Result<(PathBuf, SkillManifest), String> {
    let dir = verify_contained(workspace, &skill_dir(workspace, id))?;
    let raw = std::fs::read_to_string(dir.join("manifest.json"))
        .map_err(|e| format!("Skill '{id}' manifest not found: {e}"))?;
    let m: SkillManifest =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid manifest JSON for '{id}': {e}"))?;
    Ok((dir, m))
}

pub fn save_manifest(dir: &Path, manifest: &SkillManifest) -> Result<(), String> {
    let raw = serde_json::to_string_pretty(manifest).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("manifest.json"), raw).map_err(|e| e.to_string())
}

pub fn validate_skill(workspace: &Path, id: &str) -> Result<SkillValidationReport, String> {
    let (dir, m) = load_manifest(workspace, id)?;
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut policy_violation = false;

    if m.description.trim().is_empty() {
        errors.push("manifest.description is empty".into());
    }
    let skill_md_path = dir.join("SKILL.md");
    if !skill_md_path.exists() {
        errors.push("SKILL.md missing".into());
    } else {
        let md = std::fs::read_to_string(&skill_md_path).map_err(|e| e.to_string())?;
        if md.trim().len() < 20 {
            warnings.push("SKILL.md is very short (<20 chars)".into());
        }
        let pol = check_policy_escalation(&md);
        if !pol.is_empty() {
            policy_violation = true;
            errors.extend(pol);
        }
    }
    for sub in ["scripts", "references", "examples", "tests", "knowledge"] {
        if !dir.join(sub).is_dir() {
            warnings.push(format!("Recommended subdirectory '{sub}/' missing"));
        }
    }
    let valid = errors.is_empty();
    if valid {
        let mut upd = m;
        if matches!(
            upd.lifecycle,
            SkillLifecycleState::Draft | SkillLifecycleState::SandboxTested
        ) {
            upd.lifecycle = SkillLifecycleState::Validated;
        }
        upd.last_verified = Some(Utc::now().to_rfc3339());
        upd.updated_at = Utc::now().to_rfc3339();
        save_manifest(&dir, &upd)?;
    }
    Ok(SkillValidationReport {
        id: sanitize_skill_id(id),
        valid,
        errors,
        warnings,
        policy_violation,
    })
}

pub fn update_skill(
    workspace: &Path,
    id: &str,
    new_description: Option<&str>,
    new_skill_md: Option<&str>,
    new_script: Option<(&str, &str)>,
    changelog_note: &str,
) -> Result<SkillManifest, String> {
    let (dir, mut m) = load_manifest(workspace, id)?;
    if let Some(md) = new_skill_md {
        let pol = check_policy_escalation(md);
        if !pol.is_empty() {
            return Err(pol.join("; "));
        }
        std::fs::write(dir.join("SKILL.md"), md).map_err(|e| e.to_string())?;
    }
    if let Some((script_name, content)) = new_script {
        let safe_name = Path::new(script_name)
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| "Invalid script filename".to_string())?;
        let pol = check_policy_escalation(content);
        if !pol.is_empty() {
            return Err(pol.join("; "));
        }
        let sdir = dir.join("scripts");
        std::fs::create_dir_all(&sdir).map_err(|e| e.to_string())?;
        std::fs::write(sdir.join(safe_name), content).map_err(|e| e.to_string())?;
    }
    if let Some(desc) = new_description {
        m.description = desc.trim().to_string();
    }
    m.revision_number += 1;
    m.version = format!("0.1.{}", m.revision_number.saturating_sub(1));
    m.lifecycle = SkillLifecycleState::Revision;
    m.updated_at = Utc::now().to_rfc3339();
    save_manifest(&dir, &m)?;

    let md_now = std::fs::read_to_string(dir.join("SKILL.md")).unwrap_or_default();
    snapshot_revision(&dir, m.revision_number, &m, &md_now)?;

    let cl_path = dir.join("CHANGELOG.md");
    let prev = std::fs::read_to_string(&cl_path).unwrap_or_default();
    let entry = format!(
        "\n## v{} (rev {}, {})\n- {}\n",
        m.version,
        m.revision_number,
        m.updated_at,
        if changelog_note.trim().is_empty() {
            "Updated skill contents"
        } else {
            changelog_note.trim()
        }
    );
    let _ = std::fs::write(cl_path, format!("{prev}{entry}"));
    Ok(m)
}

pub fn set_skill_lifecycle(
    workspace: &Path,
    id: &str,
    state: SkillLifecycleState,
) -> Result<SkillManifest, String> {
    let (dir, mut m) = load_manifest(workspace, id)?;
    m.lifecycle = state;
    if state == SkillLifecycleState::Active {
        m.last_verified = Some(Utc::now().to_rfc3339());
        m.confidence = m.confidence.max(0.75);
    }
    m.updated_at = Utc::now().to_rfc3339();
    save_manifest(&dir, &m)?;
    Ok(m)
}

pub fn record_skill_outcome(
    workspace: &Path,
    id: &str,
    succeeded: bool,
) -> Result<SkillManifest, String> {
    let (dir, mut m) = load_manifest(workspace, id)?;
    if succeeded {
        m.success_count += 1;
    } else {
        m.failure_count += 1;
    }
    let total = (m.success_count + m.failure_count) as f32;
    if total > 0.0 {
        m.confidence = ((m.success_count as f32 + 1.0) / (total + 2.0)).clamp(0.05, 0.99);
    }
    m.updated_at = Utc::now().to_rfc3339();
    save_manifest(&dir, &m)?;
    Ok(m)
}

pub fn list_revisions(workspace: &Path, id: &str) -> Vec<u32> {
    let dir = skill_dir(workspace, id).join(".revisions");
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut revs: Vec<u32> = rd
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_str()?
                .strip_prefix('v')?
                .parse::<u32>()
                .ok()
        })
        .collect();
    revs.sort();
    revs
}

pub fn rollback_skill(
    workspace: &Path,
    id: &str,
    target_rev: u32,
) -> Result<SkillManifest, String> {
    let (dir, _cur) = load_manifest(workspace, id)?;
    let rev_dir = dir.join(".revisions").join(format!("v{target_rev}"));
    if !rev_dir.is_dir() {
        return Err(format!("Revision v{target_rev} not found for skill '{id}'"));
    }
    let m_raw =
        std::fs::read_to_string(rev_dir.join("manifest.json")).map_err(|e| e.to_string())?;
    let md_raw = std::fs::read_to_string(rev_dir.join("SKILL.md")).map_err(|e| e.to_string())?;
    let mut m: SkillManifest = serde_json::from_str(&m_raw).map_err(|e| e.to_string())?;
    m.updated_at = Utc::now().to_rfc3339();
    std::fs::write(dir.join("SKILL.md"), &md_raw).map_err(|e| e.to_string())?;
    save_manifest(&dir, &m)?;
    Ok(m)
}

pub fn read_skill_payload(workspace: &Path, id: &str) -> Result<Value, String> {
    let (dir, m) = load_manifest(workspace, id)?;
    let skill_md = std::fs::read_to_string(dir.join("SKILL.md")).unwrap_or_default();
    let scripts: Vec<String> = std::fs::read_dir(dir.join("scripts"))
        .ok()
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    let refs: Vec<String> = std::fs::read_dir(dir.join("references"))
        .ok()
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({
        "manifest": m,
        "skill_md": skill_md,
        "scripts": scripts,
        "references": refs,
        "revisions": list_revisions(workspace, id),
    }))
}
