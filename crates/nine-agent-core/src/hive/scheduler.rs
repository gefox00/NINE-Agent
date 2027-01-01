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
    active_leisure: Option<CancellationToken>,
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

// Waiting is cancellable even if the caller drops the future (select!, timeout,
// task abort). A stale ticket at the head would block all further inference.
struct PendingTicket<'a> {
    scheduler: &'a InferenceScheduler,
    seq: u64,
    queued: bool,
}

impl Drop for PendingTicket<'_> {
    fn drop(&mut self) {
        if !self.queued {
            return;
        }
        if let Ok(mut g) = self.scheduler.inner.lock() {
            g.queue.retain(|x| x.seq != self.seq);
            g.stats.queue_depth = g.queue.len();
            g.stats.total_cancelled_waits += 1;
        }
        self.scheduler.notify.notify_waiters();
    }
}

impl Drop for InferencePermit {
    fn drop(&mut self) {
        let inf_ms = self.started.elapsed().as_millis() as u64;
        if let Ok(mut g) = self.scheduler.inner.lock() {
            g.busy = false;
            g.active_leisure = None;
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
        self.acquire_inner(agent_id, priority, cancel, false).await
    }

    /// Pass a dedicated token for this leisure run. Higher-priority work
    /// requests cancellation, but cannot use the slot until the holder drops
    /// its permit after stopping. Regular HIVE background jobs are unaffected.
    pub async fn acquire_leisure(
        &self,
        agent_id: &str,
        cancel: &CancellationToken,
    ) -> Result<InferencePermit, String> {
        self.acquire_inner(agent_id, InferencePriority::Background, cancel, true)
            .await
    }

    async fn acquire_inner(
        &self,
        agent_id: &str,
        priority: InferencePriority,
        cancel: &CancellationToken,
        leisure: bool,
    ) -> Result<InferencePermit, String> {
        let t_wait = Instant::now();
        let (mut ticket, preempt) = {
            let mut g = self
                .inner
                .lock()
                .map_err(|_| "scheduler mutex poisoned".to_string())?;
            if g.queue.len() >= 256 {
                // Still preempt leisure: rejecting the caller must not
                // leave a background run holding the slot uncancelled.
                let preempt = if priority > InferencePriority::Background {
                    g.active_leisure.clone()
                } else {
                    None
                };
                drop(g);
                if let Some(token) = preempt.filter(|_| !cancel.is_cancelled()) {
                    token.cancel();
                }
                return Err("inference queue full".into());
            }
            g.next_seq += 1;
            let seq = g.next_seq;
            g.queue.push(QueueTicket { priority, seq });
            g.stats.queue_depth = g.queue.len();
            if g.stats.queue_depth > g.stats.peak_queue_depth {
                g.stats.peak_queue_depth = g.stats.queue_depth;
            }
            let preempt = if priority > InferencePriority::Background {
                g.active_leisure.clone()
            } else {
                None
            };
            (
                PendingTicket {
                    scheduler: self,
                    seq,
                    queued: true,
                },
                preempt,
            )
        };
        // Cancelling can wake other tasks. Never do it under the scheduler lock.
        if let Some(token) = preempt.filter(|_| !cancel.is_cancelled()) {
            token.cancel();
        }

        loop {
            // Capture the notify_waiters generation *before* checking the
            // queue so a release between checking and awaiting cannot be lost.
            let changed = self.notify.notified();
            if cancel.is_cancelled() {
                return Err("inference slot wait cancelled".into());
            }

            let granted = {
                let mut g = self
                    .inner
                    .lock()
                    .map_err(|_| "scheduler mutex poisoned".to_string())?;
                if !g.busy && g.queue.peek().map(|x| x.seq) == Some(ticket.seq) {
                    g.queue.pop();
                    ticket.queued = false;
                    g.busy = true;
                    g.active_leisure = leisure.then(|| cancel.clone());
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
                _ = changed => {},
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::Pin;
    use std::time::Duration;

    // Poll exactly once, avoiding sleep-based assumptions about enqueue order.
    async fn enqueue<F: Future>(wait: Pin<&mut F>) {
        tokio::select! {
            biased;
            _ = wait => panic!("inference slot should still be held"),
            _ = std::future::ready(()) => {}
        }
    }

    #[tokio::test]
    async fn dropped_leisure_wait_removes_ticket_and_unblocks_next() {
        let scheduler = InferenceScheduler::new();
        let cancel = CancellationToken::new();
        let holder = scheduler
            .acquire("holder", InferencePriority::Worker, &cancel)
            .await
            .unwrap();
        let mut first = Box::pin(scheduler.acquire_leisure("first", &cancel));
        let mut second =
            Box::pin(scheduler.acquire("second", InferencePriority::Background, &cancel));
        enqueue(first.as_mut()).await;
        enqueue(second.as_mut()).await;
        assert_eq!(scheduler.stats().queue_depth, 2);
        drop(holder);
        // The second waiter wakes before the first and has to wait again.
        enqueue(second.as_mut()).await;
        drop(first);
        assert_eq!(scheduler.stats().queue_depth, 1);
        assert_eq!(scheduler.stats().total_cancelled_waits, 1);
        let _next = tokio::time::timeout(Duration::from_secs(1), second)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(scheduler.stats().queue_depth, 0);
        assert!(!cancel.is_cancelled());
    }

    #[tokio::test]
    async fn work_preempts_only_leisure_and_waits_for_permit_release() {
        let scheduler = InferenceScheduler::new();
        let work = CancellationToken::new();
        let leisure = work.child_token();
        let holder = scheduler.acquire_leisure("idle", &leisure).await.unwrap();
        let mut background =
            Box::pin(scheduler.acquire("hive", InferencePriority::Background, &work));
        enqueue(background.as_mut()).await;
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(scheduler
            .acquire("gone", InferencePriority::Worker, &cancelled)
            .await
            .is_err());
        assert!(!leisure.is_cancelled());
        let mut urgent =
            Box::pin(scheduler.acquire("urgent", InferencePriority::UserInteractive, &work));
        enqueue(urgent.as_mut()).await;
        assert!(leisure.is_cancelled());
        assert_eq!(scheduler.stats().active_holder.as_deref(), Some("idle"));
        drop(holder);
        drop(urgent.await.unwrap());
        let normal = background.await.unwrap();
        let mut more = Box::pin(scheduler.acquire("more", InferencePriority::Worker, &work));
        enqueue(more.as_mut()).await;
        assert!(!work.is_cancelled());
        drop(normal);
        drop(more.await.unwrap());
        assert!(scheduler.stats().active_holder.is_none());
    }
}
