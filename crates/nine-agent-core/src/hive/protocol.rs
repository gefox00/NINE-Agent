//! HIVE Stage 2 Structured Agent Communication Protocol.
//!
//! Typed messages prevent aimless peer-to-peer chatter, enforce deduplication by `message_id`,
//! track monotonic ordering sequence numbers, and pass compact `artifact_refs` instead of blobs.

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HiveMessageKind {
    TaskAssignment,
    TaskAccepted,
    TaskRejected,
    ProgressUpdate,
    ArtifactPublished,
    Question,
    Clarification,
    ReviewRequest,
    ReviewResult,
    RevisionRequest,
    ErrorReport,
    ApprovalRequest,
    TaskCompleted,
    TaskFailed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HiveMessage {
    pub message_id: String,
    pub seq: u64,
    pub kind: HiveMessageKind,
    pub from_agent: String,
    pub to_agent: String,
    pub task_id: String,
    pub timestamp: String,
    pub summary: String,
    #[serde(default)]
    pub artifact_refs: Vec<String>,
    #[serde(default)]
    pub payload: Value,
}

const MAX_MESSAGE_LOG: usize = 512;

#[derive(Default)]
struct BusInner {
    next_seq: u64,
    seen_ids: HashSet<String>,
    log: VecDeque<HiveMessage>,
}

#[derive(Clone, Default)]
pub struct HiveMessageBus {
    inner: Arc<Mutex<BusInner>>,
}

#[derive(Debug, Clone)]
pub struct MessageDraft {
    pub kind: HiveMessageKind,
    pub from: String,
    pub to: String,
    pub task_id: String,
    pub summary: String,
    pub artifact_refs: Vec<String>,
    pub payload: Value,
}

impl HiveMessageBus {
    pub fn new() -> Self {
        Self::default()
    }

    /// Publishes a typed message; returns `Ok(false)` if duplicate `message_id` is suppressed.
    pub fn send(&self, mut msg: HiveMessage) -> Result<bool, String> {
        let mut g = self
            .inner
            .lock()
            .map_err(|_| "message bus mutex poisoned".to_string())?;
        if !g.seen_ids.insert(msg.message_id.clone()) {
            return Ok(false);
        }
        g.next_seq += 1;
        msg.seq = g.next_seq;
        if msg.timestamp.is_empty() {
            msg.timestamp = Utc::now().to_rfc3339();
        }
        if g.log.len() >= MAX_MESSAGE_LOG {
            g.log.pop_front();
        }
        g.log.push_back(msg);
        Ok(true)
    }

    pub fn emit(&self, draft: MessageDraft) -> Result<HiveMessage, String> {
        let msg = HiveMessage {
            message_id: format!("msg_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
            seq: 0,
            kind: draft.kind,
            from_agent: draft.from,
            to_agent: draft.to,
            task_id: draft.task_id,
            timestamp: Utc::now().to_rfc3339(),
            summary: draft.summary,
            artifact_refs: draft.artifact_refs,
            payload: draft.payload,
        };
        let mut g = self
            .inner
            .lock()
            .map_err(|_| "message bus mutex poisoned".to_string())?;
        g.seen_ids.insert(msg.message_id.clone());
        g.next_seq += 1;
        let mut out = msg;
        out.seq = g.next_seq;
        if g.log.len() >= MAX_MESSAGE_LOG {
            g.log.pop_front();
        }
        g.log.push_back(out.clone());
        Ok(out)
    }

    pub fn recent(&self, limit: usize) -> Vec<HiveMessage> {
        let Ok(g) = self.inner.lock() else {
            return Vec::new();
        };
        g.log
            .iter()
            .rev()
            .take(limit)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    }

    pub fn for_task(&self, task_id: &str) -> Vec<HiveMessage> {
        self.inner
            .lock()
            .map(|g| {
                g.log
                    .iter()
                    .filter(|m| m.task_id == task_id)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
}
