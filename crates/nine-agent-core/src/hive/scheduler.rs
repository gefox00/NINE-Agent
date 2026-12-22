//! Single-Flight Priority Time-Sliced Inference Scheduler (`parallel=1` aware).
//!
//! Shares ONE `Arc<dyn InferenceBackend>` across all HIVE agents (zero duplicate model loading).
//! Agents acquire a slot strictly during LLM generation and release it immediately before executing
//! external tools, allowing tool I/O to overlap with another agent's inference turn.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InferencePriority {
    Background = 1,
    Worker = 2,
    Verifier = 3,
    Orchestrator = 4,
    UserInteractive = 5,
}

#[derive(Debug, Clone, Eq, PartialEq)]
struct QueueTicket {
    priority: InferencePriority,
    seq: u64,
}

impl Ord for QueueTicket {
    fn cmp(&self, other: &Self) -> Ordering {
        self.priority
            .cmp(&other.priority)
            .then_with(|| other.seq.cmp(&self.seq)) // FIFO within same priority
    }
}

impl PartialOrd for QueueTicket {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SchedulerStats {
    pub active_holder: Option<String>,
    pub queue_depth: usize,
    pub peak_queue_depth: usize,
    pub total_granted: u64,
    pub total_cancelled_waits: u64,
    pub total_wait_ms: u64,
    pub total_inference_ms: u64,
}

#[derive(Default)]
struct Inner {
    busy: bool,
    next_seq: u64,
    queue: BinaryHeap<QueueTicket>,
    stats: SchedulerStats,
}

#[derive(Clone)]
pub struct InferenceScheduler {
    inner: Arc<Mutex<Inner>>,
    notify: Arc<Notify>,
}

impl Default for InferenceScheduler {
    fn default() -> Self {
        Self::new()
    }
}

pub struct InferencePermit {
    scheduler: InferenceScheduler,
    started: Instant,
    pub wait_ms: u64,
}

impl Drop for InferencePermit {
    fn drop(&mut self) {
        let inf_ms = self.started.elapsed().as_millis() as u64;
        if let Ok(mut g) = self.scheduler.inner.lock() {
            g.busy = false;
            g.stats.active_holder = None;
            g.stats.total_inference_ms = g.stats.total_inference_ms.saturating_add(inf_ms);
        }
        self.scheduler.notify.notify_waiters();
    }
}

impl InferenceScheduler {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner::default())),
            notify: Arc::new(Notify::new()),
        }
    }

    pub async fn acquire(
        &self,
        agent_id: &str,
        priority: InferencePriority,
        cancel: &CancellationToken,
    ) -> Result<InferencePermit, String> {
        let t_wait = Instant::now();
        let ticket = {
            let mut g = self
                .inner
                .lock()
                .map_err(|_| "scheduler mutex poisoned".to_string())?;
            g.next_seq += 1;
            let t = QueueTicket {
                priority,
                seq: g.next_seq,
            };
            g.queue.push(t.clone());
            g.stats.queue_depth = g.queue.len();
            if g.stats.queue_depth > g.stats.peak_queue_depth {
                g.stats.peak_queue_depth = g.stats.queue_depth;
            }
            t
        };

        loop {
            if cancel.is_cancelled() {
                if let Ok(mut g) = self.inner.lock() {
                    g.queue.retain(|x| x.seq != ticket.seq);
                    g.stats.queue_depth = g.queue.len();
                    g.stats.total_cancelled_waits += 1;
                }
                self.notify.notify_waiters();
                return Err("inference slot wait cancelled".into());
            }

            let granted = {
                let mut g = self
                    .inner
                    .lock()
                    .map_err(|_| "scheduler mutex poisoned".to_string())?;
                if !g.busy && g.queue.peek().map(|x| x.seq) == Some(ticket.seq) {
                    g.queue.pop();
                    g.busy = true;
                    g.stats.active_holder = Some(agent_id.to_string());
                    g.stats.queue_depth = g.queue.len();
                    g.stats.total_granted += 1;
                    let wms = t_wait.elapsed().as_millis() as u64;
                    g.stats.total_wait_ms = g.stats.total_wait_ms.saturating_add(wms);
                    Some(wms)
                } else {
                    None
                }
            };

            if let Some(wait_ms) = granted {
                return Ok(InferencePermit {
                    scheduler: self.clone(),
                    started: Instant::now(),
                    wait_ms,
                });
            }

            tokio::select! {
                _ = cancel.cancelled() => {},
                _ = self.notify.notified() => {},
            }
        }
    }

    pub fn stats(&self) -> SchedulerStats {
        self.inner
            .lock()
            .map(|g| g.stats.clone())
            .unwrap_or_default()
    }
}
