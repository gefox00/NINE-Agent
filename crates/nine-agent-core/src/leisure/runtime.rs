//! Host admission and the one inference-only run loop. No session or memory
//! map is held across waits. The workspace lock covers load through settlement.
use super::{
    seconds, storage::StateFile, ActivityContext, ActivityMode, ActivityState, EndReason,
    LeisureState, MeasuredUsage, RunReport, StopStatus, CONTEXT_BYTES,
};
use crate::{
    hive::{root_team_permission_ceiling, InferenceScheduler, PermissionSet},
    AgentRuntime,
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use chrono::Utc;
use nine_core_client::{BackendError, CompletionResult, InferenceBackend, StreamChunk};
use nine_protocol::{AgentEvent, ChatMessage, ToolDefinition, ToolRisk};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use tokio::time::{sleep_until, timeout, Instant};
use tokio_util::sync::CancellationToken;

const STOP_GRACE: Duration = Duration::from_secs(2);
/// Upper bound for a foreground caller waiting on the leisure supervisor to
/// settle. The supervisor itself is bounded (request deadline + STOP_GRACE);
/// this only fences a supervisor stuck in synchronous settlement I/O so a
/// work turn cannot wait forever on `closed`.
const FOREGROUND_CLOSE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct LeisureRequest {
    pub activity_id: String,
    pub system_prompt: String,
    pub user_prompt: String,
    pub resume: bool,
    pub timeout: Duration,
    pub max_steps: u32,
}

// Host admission is deliberately absent from AgentConfig, serde, tools, and UI.
// Only the isolated test fixture installs a Host. Neither ApprovalMode nor
// workspace-writable JSON is evidence of owner authorization.
#[cfg_attr(test, derive(Default))]
pub(crate) struct Host {
    admission: Arc<Mutex<Admission>>,
    unsaved: AtomicBool,
}

#[derive(Default)]
struct Admission {
    active: Option<(CancellationToken, CancellationToken)>,
    foreground: usize,
}

struct Flight {
    admission: Arc<Mutex<Admission>>,
    cancel: CancellationToken,
    closed: CancellationToken,
}

impl Drop for Flight {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Ok(mut gate) = self.admission.lock() {
            gate.active = None;
        }
        self.closed.cancel();
    }
}

pub(crate) struct Foreground<'a>(&'a Host);

impl Drop for Foreground<'_> {
    fn drop(&mut self) {
        if let Ok(mut gate) = self.0.admission.lock() {
            gate.foreground -= 1;
        }
    }
}

impl Host {
    fn enter(&self, cancel: CancellationToken) -> Result<Flight> {
        let mut gate = self
            .admission
            .lock()
            .map_err(|_| anyhow!("leisure admission unavailable"))?;
        ensure!(
            gate.foreground == 0 && gate.active.is_none(),
            "leisure host busy"
        );
        let closed = CancellationToken::new();
        gate.active = Some((cancel.clone(), closed.clone()));
        Ok(Flight {
            admission: self.admission.clone(),
            cancel,
            closed,
        })
    }

    pub(crate) fn interrupt(&self) {
        let active = self.admission.lock().ok().and_then(|g| g.active.clone());
        if let Some((cancel, _)) = active {
            cancel.cancel();
        }
    }
}

impl AgentRuntime {
    /// Ordinary turns can use non-HIVE inference paths. Admit work first and
    /// wait for the leisure supervisor to finish. Independent sessions still
    /// run concurrently. Production, with no host, takes no additional locks.
    pub(crate) async fn enter_foreground(&self) -> Result<Option<Foreground<'_>>> {
        let Some(host) = &self.leisure_host else {
            return Ok(None);
        };
        let active = {
            let mut gate = host
                .admission
                .lock()
                .map_err(|_| anyhow!("leisure admission unavailable"))?;
            gate.foreground += 1;
            gate.active.clone()
        };
        let guard = Foreground(host);
        if let Some((cancel, closed)) = active {
            cancel.cancel();
            // Bounded wait: if the supervisor never settles (e.g. blocked in
            // synchronous checkpoint I/O), surface an error instead of
            // hanging the foreground caller forever. The foreground count
            // stays raised via `guard`, so no new leisure run can start
            // until this caller returns.
            timeout(FOREGROUND_CLOSE_TIMEOUT, closed.cancelled())
                .await
                .map_err(|_| {
                    anyhow!(
                        "leisure supervisor did not settle within {:?}",
                        FOREGROUND_CLOSE_TIMEOUT
                    )
                })?;
        }
        Ok(Some(guard))
    }

    pub fn leisure_unsaved(&self) -> bool {
        self.leisure_host
            .as_ref()
            .is_some_and(|h| h.unsaved.load(Ordering::Acquire))
    }

    /// Cancelling the caller also cancels the request. The supervisor retains
    /// the lock and permit until the backend has responded or grace expires.
    pub async fn run_leisure(
        self: &Arc<Self>,
        req: LeisureRequest,
        interrupt: CancellationToken,
    ) -> Result<RunReport> {
        let host = self
            .leisure_host
            .as_ref()
            .context("leisure disabled by host")?;
        let deadline = Instant::now()
            .checked_add(req.timeout)
            .context("invalid leisure deadline")?;
        let flight = host.enter(interrupt.child_token())?;
        let _cancel_on_drop = flight.cancel.clone().drop_guard();
        let rt = self.clone();
        tokio::spawn(async move {
            let result = rt.run_isolated(req, &flight.cancel, deadline).await;
            if let Err(e) = &result {
                tracing::warn!(error = %e, "leisure run rejected or failed");
            }
            drop(flight);
            result
        })
        .await
        .context("leisure supervisor failed")?
    }

    /// Persist a checkpoint without blocking the async executor.
    ///
    /// `StateFile::save` performs synchronous write + `sync_all` + rename.
    /// Running it inline on a current-thread runtime stalls every other
    /// task and timer (cancel selects, deadlines, grace timeouts) for the
    /// duration of the I/O, and indefinitely if the filesystem stalls.
    /// The save therefore runs on the blocking pool; the supervisor still
    /// owns the state-file lock for the whole run, so exclusivity and
    /// write-ahead ordering are unchanged.
    async fn checkpoint(&self, file: &StateFile, state: &LeisureState) -> Result<()> {
        let host = self
            .leisure_host
            .as_ref()
            .context("leisure disabled by host")?;
        let path = file.path().to_owned();
        let state = state.clone();
        let result = tokio::task::spawn_blocking(move || {
            StateFile::save_to(&path, &state)
        })
        .await
        .context("leisure checkpoint task failed")?;
        host.unsaved.store(result.is_err(), Ordering::Release);
        if let Err(err) = &result {
            self.emit(AgentEvent::PersistenceFailed {
                session_id: "leisure".into(),
                operation: "leisure_checkpoint".into(),
                message: format!("{err:#}"),
                retryable: false,
            });
        }
        result
    }

    async fn run_isolated(
        &self,
        req: LeisureRequest,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<RunReport> {
        // Use HIVE's existing child grant ceiling. Empty permissions and
        // categories are intentional even when the main session is FullAuto.
        let permissions = root_team_permission_ceiling().derive_child(&PermissionSet {
            allowed: Default::default(),
            allowed_categories: Default::default(),
            max_tool_risk: ToolRisk::ReadOnly,
        });
        let tools = self
            .registry
            .definitions_for_categories(&permissions.allowed_categories);
        ensure!(
            permissions.allowed.is_empty() && tools.is_empty(),
            "leisure requires an empty grant"
        );
        let path = LeisureState::default_path(&self.config.workspace);
        let file = StateFile::lock(&path)?;
        let mut state = file.read()?;
        state.validate()?;
        if state.recover_after_restart() {
            self.checkpoint(&file, &state).await?;
            bail!("recovered interrupted leisure activity; no automatic replay");
        }
        ensure!(
            state.enabled && state.mode == ActivityMode::Idle,
            "leisure disabled or not idle"
        );
        ensure!(
            !state.stop_unconfirmed,
            "previous stop unconfirmed; host review required"
        );
        let i = state
            .activities
            .iter()
            .position(|a| a.id == req.activity_id)
            .context("unknown leisure activity")?;
        let activity = &mut state.activities[i];
        let expected = if req.resume {
            ActivityState::Paused
        } else {
            ActivityState::Queued
        };
        ensure!(
            activity.state == expected,
            "activity is not eligible for this request"
        );
        ensure!(
            !req.user_prompt.trim().is_empty()
                && req.user_prompt.len() <= CONTEXT_BYTES
                && req.system_prompt.len() <= CONTEXT_BYTES,
            "invalid leisure prompt"
        );
        if req.resume && !activity.context.goal.is_empty() {
            ensure!(
                activity.context.goal == req.user_prompt,
                "resume goal mismatch"
            );
        } else {
            activity.context = ActivityContext {
                goal: req.user_prompt.clone(),
                ..Default::default()
            };
        }
        activity.state = ActivityState::Active;
        activity.updated_at = Utc::now().to_rfc3339();
        state.mode = ActivityMode::Leisure;
        let count = state
            .kind_counts
            .entry(format!("{:?}", activity.kind))
            .or_default();
        *count = count.saturating_add(1);
        let before = state.budget.usage();
        state.run_start = Some(super::RunStart {
            before,
            resumed: req.resume,
        });
        let mut stop = StopStatus::NotStarted;
        let mut conservative_charge = false;

        let end_reason = loop {
            if cancel.is_cancelled() {
                break EndReason::Interrupted;
            }
            if Instant::now() >= deadline {
                break EndReason::TimedOut;
            }
            if state.budget.exhausted() {
                break EndReason::BudgetExhausted;
            }
            if state.budget.delta(before).steps >= req.max_steps {
                break EndReason::StepLimit;
            }

            let messages = state.activities[i].context.messages(&req.system_prompt);
            let (secs, _, tokens) = state.budget.remaining();
            // Reserve prompt bytes + framing and the backend output ceiling.
            // Production needs an enforced tokenizer/output contract before enablement.
            let token_bound = messages
                .iter()
                .map(|m| m.content.as_ref().map_or(0, String::len) as u64 + 32)
                .sum::<u64>()
                + u64::from(self.config.client.max_tokens);
            if tokens < token_bound || self.config.client.max_tokens == 0 {
                break EndReason::BudgetExhausted;
            }
            let reserve = MeasuredUsage {
                elapsed_secs: secs.min(seconds(
                    deadline.saturating_duration_since(Instant::now()) + STOP_GRACE,
                )),
                steps: 1,
                tokens: token_bound,
                ..Default::default()
            };
            // Write ahead. A process loss retains this debit and fences replay.
            let prior = state.budget.clone();
            state.budget.charge(reserve);
            state.pending = Some(reserve);
            self.checkpoint(&file, &state).await?;

            let attempt = infer(
                self.backend.as_ref(),
                self.hive.scheduler(),
                &messages,
                &tools,
                cancel,
                deadline,
                secs,
            )
            .await;
            state.pending = None;
            state.budget = prior;
            stop = attempt.stop;
            if stop == StopStatus::NotStarted {
                break attempt.reason.context("scheduler exit missing reason")?;
            }
            let measured = attempt
                .reply
                .as_ref()
                .and_then(|r| MeasuredUsage::from_timings(&r.timings, attempt.elapsed));
            conservative_charge |= measured.is_none();
            state.budget.charge(measured.unwrap_or(MeasuredUsage {
                elapsed_secs: if stop == StopStatus::Unconfirmed {
                    reserve.elapsed_secs.max(seconds(attempt.elapsed))
                } else {
                    seconds(attempt.elapsed)
                },
                ..reserve
            }));
            let context = &mut state.activities[i].context;
            let forbidden = attempt.reply.as_ref().is_some_and(|r| {
                !r.tool_calls.is_empty() || r.incomplete_tool_calls || r.unparsed_tool_markup
            });
            if !forbidden {
                context.append(&attempt.output);
                context.truncated |= attempt.truncated;
            }
            if let Some(reason) = attempt.reason {
                break reason;
            }
            if forbidden {
                break EndReason::ToolDenied;
            }
            let Some(reply) = attempt.reply else {
                break EndReason::BackendError;
            };
            if measured.is_none() {
                break EndReason::Unmeasurable;
            }
            if state.budget.overdrawn() {
                break EndReason::BudgetExhausted;
            }
            if !reply.done_seen || reply.content.trim().is_empty() {
                break EndReason::Incomplete;
            }
            match reply.finish_reason.as_deref() {
                Some("stop") => break EndReason::Completed,
                Some("length") => {
                    // Preserve the visible prefix before requesting a continuation.
                    state.activities[i].updated_at = Utc::now().to_rfc3339();
                    self.checkpoint(&file, &state).await?;
                }
                _ => break EndReason::Incomplete,
            }
        };
        let report = RunReport {
            end_reason,
            stop,
            usage: state.budget.delta(before),
            conservative_charge,
        };
        state.finish(i, report.clone(), req.resume);
        self.checkpoint(&file, &state).await?;
        Ok(report)
    }
}

impl ActivityContext {
    fn messages(&self, system: &str) -> Vec<ChatMessage> {
        let mut messages = vec![ChatMessage::system(system), ChatMessage::user(&self.goal)];
        if !self.output.is_empty() {
            messages.push(ChatMessage::assistant(
                Some(self.output.clone()),
                None,
                None,
            ));
            messages.push(ChatMessage::user(
                "Continue the same activity from the visible output.",
            ));
        }
        messages
    }
}

struct Attempt {
    reason: Option<EndReason>,
    stop: StopStatus,
    elapsed: Duration,
    reply: Option<CompletionResult>,
    output: String,
    truncated: bool,
}

impl Attempt {
    fn skipped(reason: EndReason) -> Self {
        Self {
            reason: Some(reason),
            stop: StopStatus::NotStarted,
            elapsed: Duration::ZERO,
            reply: None,
            output: String::new(),
            truncated: false,
        }
    }
}

async fn infer(
    backend: &dyn InferenceBackend,
    scheduler: &InferenceScheduler,
    messages: &[ChatMessage],
    tools: &[ToolDefinition],
    cancel: &CancellationToken,
    deadline: Instant,
    seconds_left: u64,
) -> Attempt {
    let permit = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Attempt::skipped(EndReason::Interrupted),
        _ = sleep_until(deadline) => return Attempt::skipped(EndReason::TimedOut),
        slot = scheduler.acquire_leisure("sept-leisure", cancel) => match slot {
            Ok(permit) => permit,
            Err(_) if cancel.is_cancelled() => return Attempt::skipped(EndReason::Interrupted),
            Err(_) => return Attempt::skipped(EndReason::BackendError),
        }
    };
    let start = Instant::now();
    if cancel.is_cancelled() {
        return Attempt::skipped(EndReason::Interrupted);
    }
    if start >= deadline {
        return Attempt::skipped(EndReason::TimedOut);
    }
    let budget_deadline = start + Duration::from_secs(seconds_left);
    let limit = deadline.min(budget_deadline);
    let expiry = if budget_deadline < deadline {
        EndReason::BudgetExhausted
    } else {
        EndReason::TimedOut
    };
    let token = cancel.child_token();
    let _abort = token.clone().drop_guard();
    let partial = Arc::new(Mutex::new(ActivityContext::default()));
    let buffer = partial.clone();
    // No inherited tools, no execution loop and no approvals in this lane.
    let mut call = backend.chat_stream_boxed(
        messages,
        tools,
        token.clone(),
        Box::new(move |chunk| {
            if let StreamChunk::Content(text) = chunk {
                buffer
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .append(&text);
            }
        }),
    );
    let mut reason = None;
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => { reason = Some(EndReason::Interrupted); None }
        _ = sleep_until(limit) => { reason = Some(expiry); None }
        reply = &mut call => Some(reply),
    };
    // Await the SAME request. Dropping a select branch alone is not an ACK.
    let result = if result.is_some() {
        result
    } else {
        token.cancel();
        timeout(STOP_GRACE, &mut call).await.ok()
    };
    drop(call);
    drop(permit);
    let elapsed = start.elapsed();
    if reason.is_none() {
        if cancel.is_cancelled() {
            reason = Some(EndReason::Interrupted);
        } else if Instant::now() >= limit {
            reason = Some(expiry);
        }
    }
    let (stop, reply) = match result {
        Some(Ok(r)) => (StopStatus::Returned, Some(r)),
        Some(Err(BackendError::Cancelled)) => {
            reason.get_or_insert(EndReason::Interrupted);
            (StopStatus::CancellationAcknowledged, None)
        }
        // During shutdown, a broken transport cannot acknowledge cancellation.
        Some(Err(_)) if reason.is_some() => (StopStatus::Unconfirmed, None),
        Some(Err(_)) => {
            reason.get_or_insert(EndReason::BackendError);
            (StopStatus::Returned, None)
        }
        None => (StopStatus::Unconfirmed, None),
    };
    let (output, truncated) = if let Some(r) = &reply {
        (r.content.clone(), false)
    } else {
        let mut prefix = partial.lock().unwrap_or_else(|p| p.into_inner());
        (std::mem::take(&mut prefix.output), prefix.truncated)
    };
    Attempt {
        reason,
        stop,
        elapsed,
        reply,
        output,
        truncated,
    }
}
