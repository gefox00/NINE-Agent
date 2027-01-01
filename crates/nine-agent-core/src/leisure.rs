//! SEPT leisure. The sole execution path is AgentRuntime::run_leisure.
//! The host owns admission, this module owns the isolated queue and ledger.
//! No owner tokens, tools, worker transcripts, memory writes or automatic replay.

mod runtime;
#[cfg(test)]
mod stop_tests;
mod storage;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod transport;

pub(super) use runtime::Host;
pub use runtime::LeisureRequest;

use crate::jane::Proposal;
use anyhow::{anyhow, ensure, Result};
use chrono::Utc;
use nine_protocol::TurnTimings;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityMode {
    Work,
    Maintenance,
    AutonomousResearch,
    Leisure,
    Social,
    Idle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    Game,
    Creative,
    FreeResearch,
    Social,
    Maintenance,
    Idle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityState {
    Queued,
    Active,
    Paused,
    Completed,
    Withdrawn,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LeisureBudget {
    base_time_secs: u64,
    base_steps: u32,
    base_tokens: u64,
    used_time_secs: u64,
    used_steps: u32,
    used_tokens: u64,
    #[serde(default)]
    used_tool_calls: u64,
}

impl Default for LeisureBudget {
    fn default() -> Self {
        Self {
            base_time_secs: 1800,
            base_steps: 20,
            base_tokens: 20_000,
            used_time_secs: 0,
            used_steps: 0,
            used_tokens: 0,
            used_tool_calls: 0,
        }
    }
}

impl LeisureBudget {
    // Legacy bonus_* fields are ignored on input. No bonus minting path.
    pub fn caps(&self) -> (u64, u32, u64) {
        (self.base_time_secs, self.base_steps, self.base_tokens)
    }
    pub fn remaining(&self) -> (u64, u32, u64) {
        (
            self.base_time_secs.saturating_sub(self.used_time_secs),
            self.base_steps.saturating_sub(self.used_steps),
            self.base_tokens.saturating_sub(self.used_tokens),
        )
    }
    pub fn exhausted(&self) -> bool {
        let (t, s, k) = self.remaining();
        t == 0 || s == 0 || k == 0
    }
    fn overdrawn(&self) -> bool {
        self.used_time_secs > self.base_time_secs
            || self.used_steps > self.base_steps
            || self.used_tokens > self.base_tokens
    }
    fn charge(&mut self, usage: MeasuredUsage) {
        self.used_time_secs = self.used_time_secs.saturating_add(usage.elapsed_secs);
        self.used_steps = self.used_steps.saturating_add(usage.steps);
        self.used_tokens = self.used_tokens.saturating_add(usage.tokens);
        self.used_tool_calls = self.used_tool_calls.saturating_add(usage.tool_calls);
    }
    fn usage(&self) -> MeasuredUsage {
        MeasuredUsage {
            elapsed_secs: self.used_time_secs,
            steps: self.used_steps,
            tokens: self.used_tokens,
            tool_calls: self.used_tool_calls,
            gpu_secs: 0,
        }
    }
    fn delta(&self, before: MeasuredUsage) -> MeasuredUsage {
        MeasuredUsage {
            elapsed_secs: self.used_time_secs.saturating_sub(before.elapsed_secs),
            steps: self.used_steps.saturating_sub(before.steps),
            tokens: self.used_tokens.saturating_sub(before.tokens),
            tool_calls: self.used_tool_calls.saturating_sub(before.tool_calls),
            gpu_secs: 0,
        }
    }
}

/// Amount debited. For unknown usage the observation marks a conservative charge.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeasuredUsage {
    pub elapsed_secs: u64,
    pub steps: u32,
    pub tokens: u64,
    pub tool_calls: u64,
    pub gpu_secs: u64,
}

fn seconds(elapsed: Duration) -> u64 {
    elapsed
        .as_secs()
        .saturating_add(u64::from(elapsed.subsec_nanos() != 0))
        .max(1)
}

impl MeasuredUsage {
    fn from_timings(t: &TurnTimings, wall: Duration) -> Option<Self> {
        if !t.timings_present
            || t.predicted_n == 0
            || t.prompt_n == 0
            || !t.total_ms.is_finite()
            || t.total_ms < 0.0
        {
            return None;
        }
        Some(Self {
            elapsed_secs: seconds(wall).max((t.total_ms / 1000.0).ceil() as u64),
            steps: 1,
            tokens: t.prompt_n.saturating_add(t.predicted_n),
            ..Default::default()
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    Completed,
    StepLimit,
    BudgetExhausted,
    TimedOut,
    Interrupted,
    BackendError,
    Unmeasurable,
    Incomplete,
    ToolDenied,
    Recovered,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopStatus {
    #[default]
    NotStarted,
    Returned,
    /// The backend returned BackendError::Cancelled. No claim about remote GPU state.
    CancellationAcknowledged,
    Unconfirmed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunReport {
    pub end_reason: EndReason,
    pub stop: StopStatus,
    pub usage: MeasuredUsage,
    pub conservative_charge: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ActivityContext {
    pub goal: String,
    pub output: String,
    pub truncated: bool,
    pub last_run: Option<RunReport>,
}

const CONTEXT_BYTES: usize = 8192;
/// Hard caps so a runaway loop cannot grow persisted state without bound.
const MAX_ACTIVITIES: usize = 64;
const MAX_HISTORY: usize = 256;
const MAX_OBSERVATIONS: usize = 256;

fn cap_vec<T>(v: &mut Vec<T>, max: usize) {
    if v.len() > max {
        v.drain(..v.len() - max);
    }
}

impl ActivityContext {
    fn append(&mut self, text: &str) {
        // Truncate the incoming chunk BEFORE appending so a single huge
        // chunk never transiently allocates beyond the cap.
        let text = if text.len() > CONTEXT_BYTES {
            self.truncated = true;
            &text[text.floor_char_boundary(text.len() - CONTEXT_BYTES)..]
        } else {
            text
        };
        self.output.push_str(text);
        if self.output.len() > CONTEXT_BYTES {
            let cut = self
                .output
                .ceil_char_boundary(self.output.len() - CONTEXT_BYTES);
            self.output.drain(..cut);
            self.truncated = true;
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Activity {
    pub id: String,
    pub title: String,
    pub kind: ActivityKind,
    pub priority: u32,
    pub state: ActivityState,
    pub progress: f32,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub context: ActivityContext,
}

impl Activity {
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        kind: ActivityKind,
        priority: u32,
        now: &str,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            kind,
            priority,
            state: ActivityState::Queued,
            progress: 0.0,
            created_at: now.to_string(),
            updated_at: now.to_string(),
            context: ActivityContext::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RunStart {
    before: MeasuredUsage,
    resumed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LeisureState {
    // A disabled snapshot may veto a run. This value cannot authorize one.
    enabled: bool,
    #[serde(default)]
    stop_unconfirmed: bool,
    /// An attempt was durably charged before dispatch and has not settled.
    #[serde(default)]
    pending: Option<MeasuredUsage>,
    #[serde(default)]
    run_start: Option<RunStart>,
    pub mode: ActivityMode,
    budget: LeisureBudget,
    pub activities: Vec<Activity>,
    pub history: Vec<String>,
    /// Observation only (counts per kind); never used to force a preference.
    pub kind_counts: BTreeMap<String, u32>,
    /// P5: observational records only — never used to force activity or improvement.
    #[serde(default)]
    pub observations: Vec<Observation>,
}

impl Default for LeisureState {
    fn default() -> Self {
        Self {
            enabled: false,
            stop_unconfirmed: false,
            pending: None,
            run_start: None,
            mode: ActivityMode::Idle,
            budget: LeisureBudget::default(),
            activities: Vec::new(),
            history: Vec::new(),
            kind_counts: BTreeMap::new(),
            observations: Vec::new(),
        }
    }
}

impl LeisureState {
    pub fn budget(&self) -> &LeisureBudget {
        &self.budget
    }

    pub fn default_path(workspace: &Path) -> PathBuf {
        workspace.join(".nine-agent").join("leisure_state.json")
    }

    fn validate(&self) -> Result<()> {
        let caps = LeisureBudget::default();
        ensure!(
            self.budget.base_time_secs <= caps.base_time_secs
                && self.budget.base_steps <= caps.base_steps
                && self.budget.base_tokens <= caps.base_tokens,
            "leisure caps exceed host limits"
        );
        let mut ids = HashSet::new();
        let mut active = 0;
        for a in &self.activities {
            ensure!(
                !a.id.trim().is_empty() && ids.insert(&a.id),
                "invalid or duplicate activity id"
            );
            ensure!(
                a.context.goal.len() <= CONTEXT_BYTES && a.context.output.len() <= CONTEXT_BYTES,
                "invalid activity context"
            );
            active += usize::from(a.state == ActivityState::Active);
        }
        ensure!(
            active <= 1 && (self.pending.is_none() || active == 1),
            "invalid active leisure state"
        );
        ensure!(
            self.activities.len() <= MAX_ACTIVITIES
                && self.history.len() <= MAX_HISTORY
                && self.observations.len() <= MAX_OBSERVATIONS,
            "leisure state exceeds host caps"
        );
        if let Some(start) = &self.run_start {
            ensure!(
                active == 1
                    && start.before.steps <= self.budget.used_steps
                    && start.before.tokens <= self.budget.used_tokens
                    && start.before.elapsed_secs <= self.budget.used_time_secs,
                "invalid leisure run baseline"
            );
        }
        if let Some(debit) = self.pending {
            ensure!(
                debit.steps == 1
                    && debit.tokens > 0
                    && debit.elapsed_secs > 0
                    && self.budget.used_steps >= 1
                    && self.budget.used_tokens >= debit.tokens
                    && self.budget.used_time_secs >= debit.elapsed_secs,
                "invalid pending debit"
            );
        }
        Ok(())
    }

    /// Exactly one recovery event, before admission. Never refund an ambiguous attempt.
    fn recover_after_restart(&mut self) -> bool {
        let Some(i) = self
            .activities
            .iter()
            .position(|a| a.state == ActivityState::Active)
        else {
            return false;
        };
        let pending = self.pending.take();
        let (usage, resumed) = match &self.run_start {
            Some(start) => (self.budget.delta(start.before), start.resumed),
            None => (pending.unwrap_or_default(), false),
        };
        self.finish(
            i,
            RunReport {
                end_reason: EndReason::Recovered,
                stop: if pending.is_some() {
                    StopStatus::Unconfirmed
                } else if usage.steps > 0 {
                    StopStatus::Returned
                } else {
                    StopStatus::NotStarted
                },
                usage,
                conservative_charge: pending.is_some(),
            },
            resumed,
        );
        true
    }

    fn finish(&mut self, i: usize, report: RunReport, resumed: bool) {
        self.run_start = None;
        let a = &mut self.activities[i];
        self.mode = ActivityMode::Idle;
        a.state = if report.end_reason == EndReason::Completed {
            a.progress = 1.0;
            ActivityState::Completed
        } else {
            ActivityState::Paused
        };
        a.updated_at = Utc::now().to_rfc3339();
        self.stop_unconfirmed |= report.stop == StopStatus::Unconfirmed;
        let reason = serde_json::json!(report.end_reason)
            .as_str()
            .unwrap()
            .to_owned();
        self.history.push(format!("{reason}:{}", a.id));
        cap_vec(&mut self.history, MAX_HISTORY);
        self.observations.push(Observation {
            activity_id: a.id.clone(),
            trigger: if report.end_reason == EndReason::Recovered {
                "recovery"
            } else {
                "explicit"
            }
            .into(),
            chosen_activity: a.title.clone(),
            reason: "isolated inference".into(),
            usage: report.usage,
            end_reason: reason,
            resumed,
            issues_found: Vec::new(),
            improvement_proposed: false,
            stop: report.stop,
            conservative_charge: report.conservative_charge,
            recorded_at: a.updated_at.clone(),
        });
        cap_vec(&mut self.observations, MAX_OBSERVATIONS);
        a.context.last_run = Some(report);
    }
    pub fn disable(&mut self) {
        self.enabled = false;
        if self.mode == ActivityMode::Leisure {
            self.mode = ActivityMode::Idle;
        }
        self.pause_active();
    }
    fn pause_active(&mut self) {
        for a in &mut self.activities {
            if a.state == ActivityState::Active {
                a.state = ActivityState::Paused;
            }
        }
    }
    pub fn register(&mut self, a: Activity) -> Result<()> {
        if !self.enabled {
            return Err(anyhow!("leisure system disabled"));
        }
        ensure!(
            !a.id.trim().is_empty() && a.state == ActivityState::Queued,
            "invalid new activity"
        );
        if self.activities.iter().any(|x| x.id == a.id) {
            return Err(anyhow!("duplicate activity id: {}", a.id));
        }
        ensure!(
            self.activities.len() < MAX_ACTIVITIES,
            "leisure activity cap reached"
        );
        self.activities.push(a);
        Ok(())
    }
    fn find_mut(&mut self, id: &str) -> Result<&mut Activity> {
        self.activities
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or_else(|| anyhow!("unknown activity: {id}"))
    }
    pub fn set_priority(&mut self, id: &str, priority: u32) -> Result<()> {
        self.find_mut(id)?.priority = priority;
        Ok(())
    }
    /// Pick highest-priority queued activity; choosing none (Idle) is valid.
    pub fn select_next(&mut self) -> Option<String> {
        if !self.enabled
            || self.budget.exhausted()
            || self.mode != ActivityMode::Idle
            || self.stop_unconfirmed
        {
            return None;
        }
        let mut best: Option<usize> = None;
        for (i, a) in self.activities.iter().enumerate() {
            if a.state == ActivityState::Queued
                && best.is_none_or(|b| a.priority > self.activities[b].priority)
            {
                best = Some(i);
            }
        }
        let i = best?;
        self.activities[i].state = ActivityState::Active;
        let count = self
            .kind_counts
            .entry(format!("{:?}", self.activities[i].kind))
            .or_default();
        *count = count.saturating_add(1);
        self.mode = ActivityMode::Leisure;
        Some(self.activities[i].id.clone())
    }
    pub fn pause(&mut self, id: &str) -> Result<()> {
        let a = self.find_mut(id)?;
        if a.state != ActivityState::Active {
            return Err(anyhow!("only an active activity can be paused"));
        }
        a.state = ActivityState::Paused;
        self.mode = ActivityMode::Idle;
        Ok(())
    }
    pub fn resume(&mut self, id: &str) -> Result<()> {
        if !self.enabled
            || self.budget.exhausted()
            || self.mode != ActivityMode::Idle
            || self.stop_unconfirmed
        {
            return Err(anyhow!("cannot resume: disabled or budget exhausted"));
        }
        let a = self.find_mut(id)?;
        if a.state != ActivityState::Paused {
            return Err(anyhow!("only a paused activity can be resumed"));
        }
        a.state = ActivityState::Active;
        self.mode = ActivityMode::Leisure;
        Ok(())
    }
    pub fn withdraw(&mut self, id: &str) -> Result<()> {
        let a = self.find_mut(id)?;
        if matches!(a.state, ActivityState::Completed | ActivityState::Withdrawn) {
            return Err(anyhow!("activity already terminal"));
        }
        let active = a.state == ActivityState::Active;
        a.state = ActivityState::Withdrawn;
        if active {
            self.mode = ActivityMode::Idle;
        }
        self.history.push(format!("withdrawn:{id}"));
        cap_vec(&mut self.history, MAX_HISTORY);
        Ok(())
    }
    /// Work / maintenance preempts leisure immediately (no polling needed).
    pub fn preempt_for_work(&mut self, mode: ActivityMode) {
        self.pause_active();
        self.mode = mode;
    }
    /// Route a discovered capability gap to the existing proposal-only Jane flow.
    pub fn propose_improvement(&self, id: &str, title: &str, diagnosis: &str) -> Proposal {
        let mut p = Proposal::new(id, title);
        p.diagnosis = diagnosis.to_string();
        p.scope = "leisure-discovered gap; implementation requires human approval".to_string();
        p.risk = "none until approved; proposal-only".to_string();
        p.verification = "tests + human review before any change".to_string();
        p
    }
}

/// P5: observational record of one leisure session. Recording only — never an
/// evaluation metric and never a trigger for forced activity or self-improvement.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    pub activity_id: String,
    pub trigger: String,
    pub chosen_activity: String,
    pub reason: String,
    pub usage: MeasuredUsage,
    pub end_reason: String,
    pub resumed: bool,
    pub issues_found: Vec<String>,
    pub improvement_proposed: bool,
    #[serde(default)]
    pub stop: StopStatus,
    #[serde(default)]
    pub conservative_charge: bool,
    #[serde(default)]
    pub recorded_at: String,
}

/// mGBA future interface only — no emulator invocation in v0.1.
pub trait MgbaBackend {
    fn start(&mut self) -> Result<()>;
    fn observe_frame(&self) -> Result<Vec<u8>>;
    fn send_input(&mut self, _button: &str) -> Result<()>;
    fn save_state(&mut self, _slot: u8) -> Result<()>;
    fn load_state(&mut self, _slot: u8) -> Result<()>;
    fn pause(&mut self) -> Result<()>;
    fn resume(&mut self) -> Result<()>;
    fn stop(&mut self) -> Result<()>;
}

pub struct MgbaUnavailable;
impl MgbaBackend for MgbaUnavailable {
    fn start(&mut self) -> Result<()> {
        Err(anyhow!(
            "mGBA backend not implemented in v0.1 (interface only)"
        ))
    }
    fn observe_frame(&self) -> Result<Vec<u8>> {
        Err(anyhow!("mGBA backend not implemented in v0.1"))
    }
    fn send_input(&mut self, _: &str) -> Result<()> {
        Err(anyhow!("mGBA backend not implemented in v0.1"))
    }
    fn save_state(&mut self, _: u8) -> Result<()> {
        Err(anyhow!("mGBA backend not implemented in v0.1"))
    }
    fn load_state(&mut self, _: u8) -> Result<()> {
        Err(anyhow!("mGBA backend not implemented in v0.1"))
    }
    fn pause(&mut self) -> Result<()> {
        Err(anyhow!("mGBA backend not implemented in v0.1"))
    }
    fn resume(&mut self) -> Result<()> {
        Err(anyhow!("mGBA backend not implemented in v0.1"))
    }
    fn stop(&mut self) -> Result<()> {
        Err(anyhow!("mGBA backend not implemented in v0.1"))
    }
}
