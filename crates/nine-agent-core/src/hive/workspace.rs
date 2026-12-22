//! HIVE Stage 2 Shared Workspace & Content-Addressed Artifact Registry.
//!
//! Large files/renders/meshes are passed strictly by `artifact_id` reference (never inlined
//! into agent-to-agent messages), with SHA-256 integrity hashes and verification states.

use chrono::Utc;
use nine_tools::analyzers::sha256_hex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactVerification {
    Unverified,
    PendingReview,
    Verified,
    Rejected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactRecord {
    pub artifact_id: String,
    pub created_by_agent: String,
    pub task_id: String,
    pub version: u32,
    pub sha256: String,
    pub size_bytes: u64,
    pub created_at: String,
    #[serde(default)]
    pub input_artifacts: Vec<String>,
    pub format: String,
    pub verification_status: ArtifactVerification,
    pub source_ref: String,
    pub summary: String,
}

#[derive(Clone, Default)]
pub struct SharedWorkspace {
    artifacts: Arc<Mutex<BTreeMap<String, ArtifactRecord>>>,
    notes: Arc<Mutex<BTreeMap<String, String>>>,
}

#[derive(Debug, Clone)]
pub struct ArtifactSpec {
    pub artifact_id: String,
    pub agent_id: String,
    pub task_id: String,
    pub format: String,
    pub input_artifacts: Vec<String>,
    pub summary: String,
}

impl SharedWorkspace {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn publish_bytes(
        &self,
        spec: ArtifactSpec,
        source_ref: impl Into<String>,
        bytes: &[u8],
    ) -> Result<ArtifactRecord, String> {
        let aid = spec.artifact_id;
        let sha = sha256_hex(bytes);
        let mut g = self
            .artifacts
            .lock()
            .map_err(|_| "workspace artifacts mutex poisoned".to_string())?;
        let next_ver = g.get(&aid).map(|r| r.version + 1).unwrap_or(1);
        let rec = ArtifactRecord {
            artifact_id: aid.clone(),
            created_by_agent: spec.agent_id,
            task_id: spec.task_id,
            version: next_ver,
            sha256: sha,
            size_bytes: bytes.len() as u64,
            created_at: Utc::now().to_rfc3339(),
            input_artifacts: spec.input_artifacts,
            format: spec.format,
            verification_status: ArtifactVerification::Unverified,
            source_ref: source_ref.into(),
            summary: spec.summary,
        };
        g.insert(aid, rec.clone());
        Ok(rec)
    }

    pub fn publish_file(&self, spec: ArtifactSpec, path: &Path) -> Result<ArtifactRecord, String> {
        let bytes = std::fs::read(path)
            .map_err(|e| format!("Failed reading artifact '{}': {e}", path.display()))?;
        self.publish_bytes(spec, path.display().to_string(), &bytes)
    }

    pub fn set_verification(
        &self,
        artifact_id: &str,
        status: ArtifactVerification,
    ) -> Result<(), String> {
        let mut g = self
            .artifacts
            .lock()
            .map_err(|_| "workspace artifacts mutex poisoned".to_string())?;
        let rec = g
            .get_mut(artifact_id)
            .ok_or_else(|| format!("Unknown artifact_id '{artifact_id}'"))?;
        rec.verification_status = status;
        Ok(())
    }

    pub fn get(&self, artifact_id: &str) -> Option<ArtifactRecord> {
        self.artifacts
            .lock()
            .ok()
            .and_then(|g| g.get(artifact_id).cloned())
    }

    pub fn list(&self) -> Vec<ArtifactRecord> {
        self.artifacts
            .lock()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default()
    }

    pub fn set_note(&self, key: impl Into<String>, value: impl Into<String>) {
        if let Ok(mut g) = self.notes.lock() {
            g.insert(key.into(), value.into());
        }
    }

    pub fn get_note(&self, key: &str) -> Option<String> {
        self.notes.lock().ok().and_then(|g| g.get(key).cloned())
    }
}
