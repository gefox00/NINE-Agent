//! PROJECT SEPT — HIVE Stage 3 Runtime:
//! Dynamic specialist spawning with isolated contexts, shared single-flight `InferenceBackend`,
//! priority slot release during tool execution, per-resource concurrency locks, locked-criteria
//! review/revision loops, pause/resume/cancel/stop-agent/retry controls, and verified-only memory.

use super::dag::{TaskDag, TaskNode, TaskStatus};
use super::governor::{GovernorLimits, GovernorSnapshot, ResourceGovernor};
use super::protocol::{HiveMessage, HiveMessageBus, HiveMessageKind, MessageDraft};
use super::scheduler::{InferencePriority, InferenceScheduler, SchedulerStats};
use super::types::{
    AgentProfile, AgentResult, AgentRole, AgentSnapshot, AgentState, HiveExecutionMode, Permission,
    PermissionSet,
};
use super::workspace::{ArtifactRecord, ArtifactSpec, ArtifactVerification, SharedWorkspace};
use chrono::Utc;
use nine_context::estimate_message_tokens;
use nine_core_client::{InferenceBackend, StreamChunk};
use nine_memory::MemoryCreate;
use nine_protocol::{ChatMessage, SideEffectClass, ToolCategory, ToolDefinition, ToolRisk};
use nine_tools::{ToolContext, ToolRegistry};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

const DEFAULT_AGENT_MAX_STEPS: usize = 6;
const DEFAULT_CONTEXT_BUDGET_TOKENS: usize = 12_000;
const DEFAULT_INFERENCE_BUDGET_TOKENS: usize = 4_096;

/// Per-resource exclusive locks keeping read-only lanes parallel while serializing conflicting writes.
#[derive(Default)]
pub struct HiveResourceLocks {
    workspace_fs: Arc<tokio::sync::Mutex<()>>,
    desktop: Arc<tokio::sync::Mutex<()>>,
    browser: Arc<tokio::sync::Mutex<()>>,
    blender_scenes: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    unity_projects: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl HiveResourceLocks {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn blender_scene_lock(&self, scene_key: &str) -> Arc<tokio::sync::Mutex<()>> {
        let key = normalize_lock_key(scene_key, "default");
        let mut g = self
            .blender_scenes
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.entry(key)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    pub fn unity_project_lock(&self, project_key: &str) -> Arc<tokio::sync::Mutex<()>> {
        let key = normalize_lock_key(project_key, "default");
        let mut g = self
            .unity_projects
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.entry(key)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Selects the narrowest exclusive lock required for a tool invocation (`None` = parallel safe).
    pub fn lock_for_tool(
        &self,
        tool_name: &str,
        args: &Value,
        risk: ToolRisk,
        side_effect: SideEffectClass,
    ) -> Option<(String, Arc<tokio::sync::Mutex<()>>)> {
        if risk == ToolRisk::ReadOnly && side_effect == SideEffectClass::None {
            return None;
        }
        if tool_name.starts_with("blender_") {
            let scene = args
                .get("blend_path")
                .or_else(|| args.get("output_path"))
                .or_else(|| args.get("scene"))
                .and_then(|v| v.as_str())
                .unwrap_or("default");
            return Some((
                format!("blender_scene:{}", normalize_lock_key(scene, "default")),
                self.blender_scene_lock(scene),
            ));
        }
        if tool_name.starts_with("unity_") || tool_name.starts_with("vrc_") {
            let proj = args
                .get("project_path")
                .or_else(|| args.get("output_dir"))
                .and_then(|v| v.as_str())
                .unwrap_or("default");
            return Some((
                format!("unity_project:{}", normalize_lock_key(proj, "default")),
                self.unity_project_lock(proj),
            ));
        }
        match side_effect {
            SideEffectClass::DesktopInput => Some(("desktop".into(), self.desktop.clone())),
            SideEffectClass::BrowserState => Some(("browser".into(), self.browser.clone())),
            SideEffectClass::None => None,
            _ => Some(("workspace_fs".into(), self.workspace_fs.clone())),
        }
    }
}

fn normalize_lock_key(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim().replace('\\', "/").to_ascii_lowercase();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed
    }
}

fn risk_rank(r: ToolRisk) -> u8 {
    match r {
        ToolRisk::ReadOnly => 0,
        ToolRisk::WorkspaceEdit => 1,
        ToolRisk::SystemAction => 2,
    }
}

/// Root grant ceiling allowed for HIVE subagents (strictly excludes all human-approval permissions).
pub fn root_team_permission_ceiling() -> PermissionSet {
    let mut allowed = BTreeSet::new();
    allowed.extend([
        Permission::ReadWorkspace,
        Permission::WriteWorkspace,
        Permission::WebResearch,
        Permission::RunTests,
        Permission::BlenderExec,
        Permission::UnityBatchExec,
        Permission::WriteMemory,
        Permission::Delegate,
    ]);
    let mut allowed_categories = BTreeSet::new();
    allowed_categories.extend([
        ToolCategory::Core,
        ToolCategory::Memory,
        ToolCategory::Filesystem,
        ToolCategory::Git,
        ToolCategory::Shell,
        ToolCategory::Research,
        ToolCategory::Mcp,
        ToolCategory::Maker,
    ]);
    PermissionSet {
        allowed,
        allowed_categories,
        max_tool_risk: ToolRisk::SystemAction,
    }
}

/// Checks whether a tool may be executed under `perms` (least-privilege + approval gate).
pub fn tool_allowed_for_permissions(
    tool_name: &str,
    category: ToolCategory,
    risk: ToolRisk,
    perms: &PermissionSet,
) -> Result<(), String> {
    if tool_name.contains("upload") && tool_name.starts_with("vrc_") {
        return Err(format!(
            "Tool '{tool_name}' requires explicit human approval (VrcUpload)"
        ));
    }
    if !perms.allowed_categories.contains(&category) {
        return Err(format!(
            "Tool category '{}' denied for agent role",
            category.as_str()
        ));
    }
    if risk_rank(risk) > risk_rank(perms.max_tool_risk) {
        return Err(format!(
            "Tool '{tool_name}' risk {:?} exceeds agent max_tool_risk {:?}",
            risk, perms.max_tool_risk
        ));
    }
    let required_perm = match tool_name {
        "write_file" | "edit_file" | "apply_patch" => Some(Permission::WriteWorkspace),
        "run_command" | "shell_exec" | "powershell" => Some(Permission::RunTests),
        "memory_store" | "memory_delete" | "rag_ingest_local" | "rag_ingest_web"
        | "rag_research" | "rag_manage" | "learn_file" => Some(Permission::WriteMemory),
        "blender_execute"
        | "blender_repair_geometry"
        | "blender_export"
        | "blender_scene_reset" => Some(Permission::BlenderExec),
        "unity_batch_run" | "vrc_world_scaffold" => Some(Permission::UnityBatchExec),
        "web_search" | "web_fetch" | "hf_space_inspect" | "hf_local_feasibility" => {
            Some(Permission::WebResearch)
        }
        _ => None,
    };
    if let Some(p) = required_perm {
        if !perms.allows(p) {
            return Err(format!(
                "Tool '{tool_name}' denied: missing permission '{p:?}'"
            ));
        }
    }
    Ok(())
}

/// Checks whether a tool is read-only and safe to run concurrently alongside other read-only calls.
fn is_external_api_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "web_search" | "web_fetch" | "hf_space_inspect" | "mcp_call_tool" | "rag_ingest_web"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamRuntimeState {
    Running,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct TeamSpec {
    pub team_id: String,
    pub goal: String,
    pub mode: HiveExecutionMode,
    pub limits: GovernorLimits,
    pub dag: TaskDag,
    /// Optional mapping: `reviewer_or_qa_task_id -> target_worker_task_id` enabling revision loops.
    pub review_targets: BTreeMap<String, String>,
    /// Parent permission ceiling (default: `root_team_permission_ceiling()`).
    pub parent_permissions: PermissionSet,
    pub enable_review_loop: bool,
    pub checkpoint_path: Option<PathBuf>,
    pub persist_verified_to_memory: bool,
    pub max_steps_per_agent: usize,
    /// Optional task-level delegation depth override (defaults to `1`).
    pub delegation_depth: usize,
}

impl TeamSpec {
    pub fn from_goal(goal: impl Into<String>, mode: HiveExecutionMode) -> Self {
        let g = goal.into();
        let team_id = format!("team_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let (dag, review_targets) = plan_team_dag(&team_id, &g, mode);
        Self {
            team_id,
            goal: g,
            mode,
            limits: GovernorLimits::default(),
            dag,
            review_targets,
            parent_permissions: root_team_permission_ceiling(),
            enable_review_loop: mode != HiveExecutionMode::Single,
            checkpoint_path: None,
            persist_verified_to_memory: false,
            max_steps_per_agent: DEFAULT_AGENT_MAX_STEPS,
            delegation_depth: 1,
        }
    }
}

/// Builds a minimal acyclic DAG matching the requested HIVE execution mode.
pub fn plan_team_dag(
    team_id: &str,
    goal: &str,
    mode: HiveExecutionMode,
) -> (TaskDag, BTreeMap<String, String>) {
    let mut dag = TaskDag::new(team_id);
    let mut review_targets = BTreeMap::new();
    match mode {
        HiveExecutionMode::Single => {
            // Single mode produces zero subagent nodes (zero delegation overhead).
        }
        HiveExecutionMode::Assisted => {
            let _ = dag.add_task(TaskNode::new(
                "implement",
                format!("Execute goal concisely: {goal}"),
                AgentRole::Developer,
                vec![],
                vec!["Result directly addresses user goal with evidence".into()],
            ));
            let _ = dag.add_task(TaskNode::new(
                "review",
                format!("Independently audit output for: {goal}"),
                AgentRole::Reviewer,
                vec!["implement".into()],
                vec!["Verify accuracy, completeness, and safety constraints".into()],
            ));
            review_targets.insert("review".into(), "implement".into());
        }
        HiveExecutionMode::Research => {
            let _ = dag.add_task(TaskNode::new(
                "research_primary",
                format!("Find primary official docs/repos for: {goal}"),
                AgentRole::Researcher,
                vec![],
                vec!["Cite exact URLs and distinguish verified facts".into()],
            ));
            let _ = dag.add_task(TaskNode::new(
                "research_community",
                format!("Find benchmarks/issues/community notes for: {goal}"),
                AgentRole::Researcher,
                vec![],
                vec!["Cite exact URLs and note limitations honestly".into()],
            ));
            let _ = dag.add_task(TaskNode::new(
                "analyze",
                format!("Synthesize findings and flag contradictions for: {goal}"),
                AgentRole::Analyst,
                vec!["research_primary".into(), "research_community".into()],
                vec!["Separate verified evidence from gaps".into()],
            ));
        }
        HiveExecutionMode::Review => {
            let _ = dag.add_task(TaskNode::new(
                "review_spec",
                format!("Audit specification, security, and logic for: {goal}"),
                AgentRole::Reviewer,
                vec![],
                vec!["List concrete defects with file/evidence refs".into()],
            ));
            let _ = dag.add_task(TaskNode::new(
                "qa_verify",
                format!("Check tests, reproducibility, and metrics for: {goal}"),
                AgentRole::Qa,
                vec![],
                vec!["Report exact measured check outcomes".into()],
            ));
        }
        HiveExecutionMode::Team => {
            let _ = dag.add_task(TaskNode::new(
                "research",
                format!("Gather relevant specs, files, and references for: {goal}"),
                AgentRole::Researcher,
                vec![],
                vec!["Provide concise sourced findings".into()],
            ));
            let _ = dag.add_task(TaskNode::new(
                "architect",
                format!("Produce minimal execution spec and interface plan for: {goal}"),
                AgentRole::Architect,
                vec![],
                vec!["Define scoped plan with verifiable checks".into()],
            ));
            let _ = dag.add_task(TaskNode::new(
                "execute",
                format!("Carry out scoped implementation/build for: {goal}"),
                AgentRole::Developer,
                vec!["research".into(), "architect".into()],
                vec!["Complete requested deliverable cleanly".into()],
            ));
            let _ = dag.add_task(TaskNode::new(
                "review",
                format!("Independently review deliverable for: {goal}"),
                AgentRole::Reviewer,
                vec!["execute".into()],
                vec!["Reject defects via VERDICT: REVISE: <reason>".into()],
            ));
            let _ = dag.add_task(TaskNode::new(
                "qa",
                format!("Run verification checks for: {goal}"),
                AgentRole::Qa,
                vec!["execute".into()],
                vec!["Report exact measured QA results".into()],
            ));
            review_targets.insert("review".into(), "execute".into());
            review_targets.insert("qa".into(), "execute".into());
        }
    }
    (dag, review_targets)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamRunOutcome {
    pub team_id: String,
    pub goal: String,
    pub mode: HiveExecutionMode,
    pub state: TeamRuntimeState,
    pub final_summary: String,
    pub dag: TaskDag,
    pub agents: Vec<AgentSnapshot>,
    pub results: Vec<AgentResult>,
    pub artifacts: Vec<ArtifactRecord>,
    pub messages: Vec<HiveMessage>,
    pub governor: GovernorSnapshot,
    pub scheduler: SchedulerStats,
    pub wall_ms: u64,
    pub inference_wait_ms: u64,
    pub tool_wait_ms: u64,
    pub total_tokens: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamSummary {
    pub team_id: String,
    pub goal: String,
    pub mode: HiveExecutionMode,
    pub state: TeamRuntimeState,
    pub tasks_done: usize,
    pub tasks_failed: usize,
    pub tasks_cancelled: usize,
    pub tasks_total: usize,
    pub active_agents: usize,
    pub spawned_agents: usize,
    pub total_tokens: usize,
    pub started_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamSnapshot {
    pub summary: TeamSummary,
    pub dag: TaskDag,
    pub agents: Vec<AgentSnapshot>,
    pub artifacts: Vec<ArtifactRecord>,
    pub recent_messages: Vec<HiveMessage>,
    pub governor: GovernorSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HiveStatusSnapshot {
    pub enabled: bool,
    pub active_mode: HiveExecutionMode,
    pub shared_model_ref: String,
    pub parallel_slots: u32,
    pub scheduler: SchedulerStats,
    pub active_teams: usize,
    pub total_teams: usize,
    pub teams: Vec<TeamSummary>,
}

struct TeamHandle {
    team_id: String,
    goal: String,
    mode: HiveExecutionMode,
    started_at: String,
    cancel: CancellationToken,
    paused: AtomicBool,
    pause_notify: Notify,
    governor: ResourceGovernor,
    workspace: SharedWorkspace,
    bus: HiveMessageBus,
    state: Mutex<TeamRuntimeState>,
    dag: Mutex<TaskDag>,
    agents: Mutex<BTreeMap<String, AgentSnapshot>>,
    agent_cancels: Mutex<HashMap<String, CancellationToken>>,
    results: Mutex<Vec<AgentResult>>,
    updated_at: Mutex<String>,
}

impl TeamHandle {
    fn set_state(&self, next: TeamRuntimeState) {
        if let Ok(mut g) = self.state.lock() {
            *g = next;
        }
        if let Ok(mut u) = self.updated_at.lock() {
            *u = Utc::now().to_rfc3339();
        }
    }

    fn record_agent_state(
        &self,
        agent_id: &str,
        next: AgentState,
        err: Option<String>,
    ) -> Result<(), String> {
        let mut g = self
            .agents
            .lock()
            .map_err(|_| "agents mutex poisoned".to_string())?;
        let snap = g
            .get_mut(agent_id)
            .ok_or_else(|| format!("Unknown agent '{agent_id}'"))?;
        if !snap.state.can_transition_to(next) {
            return Err(format!(
                "Invalid agent transition {:?} -> {:?} for '{agent_id}'",
                snap.state, next
            ));
        }
        snap.state = next;
        snap.updated_at = Utc::now().to_rfc3339();
        snap.state_history.push((snap.updated_at.clone(), next));
        if err.is_some() {
            snap.last_error = err;
        }
        Ok(())
    }

    fn update_agent_metrics(
        &self,
        agent_id: &str,
        ctx_tokens: usize,
        total_tokens: usize,
        inf_wait_ms: u64,
        tool_wait_ms: u64,
    ) {
        if let Ok(mut g) = self.agents.lock() {
            if let Some(snap) = g.get_mut(agent_id) {
                snap.context_used_tokens = ctx_tokens;
                snap.tokens_consumed = total_tokens;
                snap.inference_wait_ms = inf_wait_ms;
                snap.tool_wait_ms = tool_wait_ms;
                snap.updated_at = Utc::now().to_rfc3339();
            }
        }
    }

    fn summary(&self) -> TeamSummary {
        let state = self
            .state
            .lock()
            .map(|g| *g)
            .unwrap_or(TeamRuntimeState::Failed);
        let (done, failed, cancelled, total) = self
            .dag
            .lock()
            .map(|d| d.progress())
            .unwrap_or((0, 0, 0, 0));
        let gov = self.governor.snapshot();
        let updated_at = self
            .updated_at
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| self.started_at.clone());
        TeamSummary {
            team_id: self.team_id.clone(),
            goal: self.goal.clone(),
            mode: self.mode,
            state,
            tasks_done: done,
            tasks_failed: failed,
            tasks_cancelled: cancelled,
            tasks_total: total,
            active_agents: gov.usage.active_agents,
            spawned_agents: gov.usage.spawned_agents,
            total_tokens: gov.usage.total_tokens,
            started_at: self.started_at.clone(),
            updated_at,
        }
    }

    fn snapshot(&self) -> TeamSnapshot {
        TeamSnapshot {
            summary: self.summary(),
            dag: self
                .dag
                .lock()
                .map(|d| d.clone())
                .unwrap_or_else(|_| TaskDag::new(&self.team_id)),
            agents: self
                .agents
                .lock()
                .map(|m| m.values().cloned().collect())
                .unwrap_or_default(),
            artifacts: self.workspace.list(),
            recent_messages: self.bus.recent(100),
            governor: self.governor.snapshot(),
        }
    }

    async fn wait_if_paused(&self) {
        loop {
            // Register for notification BEFORE checking `paused`. Checking
            // first and only then creating the `notified()` future loses a
            // `notify_waiters()` that lands in between, leaving the waiter
            // asleep even though `paused` is already false.
            let notified = self.pause_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.paused.load(Ordering::SeqCst) || self.cancel.is_cancelled() {
                return;
            }
            tokio::select! {
                _ = self.cancel.cancelled() => return,
                _ = &mut notified => {}
            }
        }
    }
}

/// Collaborative multi-agent runtime sharing ONE `InferenceBackend` across all subagents.
pub struct HiveRuntime {
    backend: Arc<dyn InferenceBackend>,
    registry: Arc<ToolRegistry>,
    tool_ctx: ToolContext,
    scheduler: InferenceScheduler,
    locks: Arc<HiveResourceLocks>,
    teams: Arc<Mutex<HashMap<String, Arc<TeamHandle>>>>,
    active_mode: Mutex<HiveExecutionMode>,
    shared_model_ref: String,
}

impl HiveRuntime {
    pub fn new(
        backend: Arc<dyn InferenceBackend>,
        registry: Arc<ToolRegistry>,
        tool_ctx: ToolContext,
        shared_model_ref: impl Into<String>,
    ) -> Arc<Self> {
        Arc::new(Self {
            backend,
            registry,
            tool_ctx,
            scheduler: InferenceScheduler::new(),
            locks: Arc::new(HiveResourceLocks::new()),
            teams: Arc::new(Mutex::new(HashMap::new())),
            active_mode: Mutex::new(HiveExecutionMode::Single),
            shared_model_ref: shared_model_ref.into(),
        })
    }

    pub fn active_mode(&self) -> HiveExecutionMode {
        self.active_mode
            .lock()
            .map(|g| *g)
            .unwrap_or(HiveExecutionMode::Single)
    }

    pub fn set_mode(&self, mode: HiveExecutionMode) {
        if let Ok(mut g) = self.active_mode.lock() {
            *g = mode;
        }
    }

    pub fn scheduler(&self) -> &InferenceScheduler {
        &self.scheduler
    }

    pub fn locks(&self) -> &Arc<HiveResourceLocks> {
        &self.locks
    }

    pub fn status_snapshot(&self) -> HiveStatusSnapshot {
        let teams: Vec<TeamSummary> = self
            .teams
            .lock()
            .map(|m| m.values().map(|h| h.summary()).collect())
            .unwrap_or_default();
        let active_teams = teams
            .iter()
            .filter(|t| {
                matches!(
                    t.state,
                    TeamRuntimeState::Running | TeamRuntimeState::Paused
                )
            })
            .count();
        HiveStatusSnapshot {
            enabled: true,
            active_mode: self.active_mode(),
            shared_model_ref: self.shared_model_ref.clone(),
            parallel_slots: 1, // single-flight time-sliced scheduler
            scheduler: self.scheduler.stats(),
            active_teams,
            total_teams: teams.len(),
            teams,
        }
    }

    pub fn list_teams(&self) -> Vec<TeamSummary> {
        self.teams
            .lock()
            .map(|m| {
                let mut v: Vec<TeamSummary> = m.values().map(|h| h.summary()).collect();
                v.sort_by(|a, b| b.started_at.cmp(&a.started_at));
                v
            })
            .unwrap_or_default()
    }

    pub fn get_team(&self, team_id: &str) -> Option<TeamSnapshot> {
        self.teams
            .lock()
            .ok()
            .and_then(|m| m.get(team_id).cloned())
            .map(|h| h.snapshot())
    }

    pub fn pause_team(&self, team_id: &str) -> Result<(), String> {
        let h = self.team_handle(team_id)?;
        h.paused.store(true, Ordering::SeqCst);
        h.set_state(TeamRuntimeState::Paused);
        Ok(())
    }

    pub fn resume_team(&self, team_id: &str) -> Result<(), String> {
        let h = self.team_handle(team_id)?;
        h.paused.store(false, Ordering::SeqCst);
        h.set_state(TeamRuntimeState::Running);
        h.pause_notify.notify_waiters();
        Ok(())
    }

    pub fn cancel_team(&self, team_id: &str) -> Result<(), String> {
        let h = self.team_handle(team_id)?;
        h.cancel.cancel();
        h.pause_notify.notify_waiters();
        if let Ok(mut d) = h.dag.lock() {
            d.cancel_all("cancelled by operator");
        }
        h.set_state(TeamRuntimeState::Cancelled);
        Ok(())
    }

    pub fn stop_agent(&self, agent_id: &str) -> Result<(), String> {
        let teams: Vec<Arc<TeamHandle>> = self
            .teams
            .lock()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        for h in teams {
            let tok = h
                .agent_cancels
                .lock()
                .ok()
                .and_then(|m| m.get(agent_id).cloned());
            if let Some(t) = tok {
                t.cancel();
                return Ok(());
            }
        }
        Err(format!("Agent '{agent_id}' not found or already finished"))
    }

    pub fn retry_task(&self, team_id: &str, task_id: &str) -> Result<(), String> {
        let h = self.team_handle(team_id)?;
        let next_retry = {
            let d = h.dag.lock().map_err(|_| "dag mutex poisoned".to_string())?;
            let t = d
                .tasks
                .get(task_id)
                .ok_or_else(|| format!("Unknown task '{task_id}'"))?;
            t.retry_count + 1
        };
        h.governor.check_retry(next_retry)?;
        let mut d = h.dag.lock().map_err(|_| "dag mutex poisoned".to_string())?;
        d.request_revision(task_id, "manual operator retry".into())?;
        Ok(())
    }

    fn team_handle(&self, team_id: &str) -> Result<Arc<TeamHandle>, String> {
        self.teams
            .lock()
            .map_err(|_| "teams mutex poisoned".to_string())?
            .get(team_id)
            .cloned()
            .ok_or_else(|| format!("Unknown team '{team_id}'"))
    }

    /// Executes a complete HIVE team DAG concurrently across ready tasks while keeping LLM
    /// generation single-flight and releasing the inference permit before every tool call.
    pub async fn run_team(self: &Arc<Self>, spec: TeamSpec) -> Result<TeamRunOutcome, String> {
        spec.dag.validate_acyclic()?;
        let started = Instant::now();
        let now = Utc::now().to_rfc3339();
        let handle = Arc::new(TeamHandle {
            team_id: spec.team_id.clone(),
            goal: spec.goal.clone(),
            mode: spec.mode,
            started_at: now.clone(),
            cancel: CancellationToken::new(),
            paused: AtomicBool::new(false),
            pause_notify: Notify::new(),
            governor: ResourceGovernor::new(spec.limits.clone()),
            workspace: SharedWorkspace::new(),
            bus: HiveMessageBus::new(),
            state: Mutex::new(TeamRuntimeState::Running),
            dag: Mutex::new(spec.dag.clone()),
            agents: Mutex::new(BTreeMap::new()),
            agent_cancels: Mutex::new(HashMap::new()),
            results: Mutex::new(Vec::new()),
            updated_at: Mutex::new(now),
        });

        for _ in 0..spec.dag.tasks.len() {
            handle.governor.reserve_task()?;
        }
        if let Ok(mut teams) = self.teams.lock() {
            // Hard cap on retained teams (M6): finished handles were never
            // evicted, so repeated run_team calls grew memory without bound.
            while teams.len() >= 32 {
                let victim = teams
                    .iter()
                    .filter(|(_, h)| {
                        matches!(
                            h.state.lock().map(|g| *g),
                            Ok(TeamRuntimeState::Completed
                                | TeamRuntimeState::Failed
                                | TeamRuntimeState::Cancelled)
                        )
                    })
                    .min_by(|a, b| a.1.started_at.cmp(&b.1.started_at))
                    .map(|(id, _)| id.clone());
                match victim {
                    Some(id) => {
                        teams.remove(&id);
                    }
                    None => break,
                }
            }
            teams.insert(spec.team_id.clone(), handle.clone());
        }

        // Single mode short-circuit: zero subagent spawning overhead.
        if spec.mode == HiveExecutionMode::Single && spec.dag.tasks.is_empty() {
            handle.set_state(TeamRuntimeState::Completed);
            return Ok(self.finalize_outcome(
                &handle,
                "Single mode: zero subagents spawned.".into(),
                started.elapsed().as_millis() as u64,
            ));
        }

        let mut join_set: JoinSet<(String, String, AgentRole, AgentResult)> = JoinSet::new();
        let mut inflight_tasks: BTreeSet<String> = BTreeSet::new();
        let checkpoint_path = spec.checkpoint_path.clone();

        loop {
            handle.wait_if_paused().await;

            if handle.cancel.is_cancelled() {
                if let Ok(mut d) = handle.dag.lock() {
                    d.cancel_all("team cancelled");
                }
                handle.set_state(TeamRuntimeState::Cancelled);
                break;
            }

            // Refresh ready list and pick up to available concurrency slots.
            let to_launch = {
                let mut d = handle
                    .dag
                    .lock()
                    .map_err(|_| "dag mutex poisoned".to_string())?;
                d.refresh_ready();
                let ready = d.ready_tasks();
                let mut chosen = Vec::new();
                for tid in ready {
                    if inflight_tasks.contains(&tid) {
                        continue;
                    }
                    if handle
                        .governor
                        .try_acquire_agent(spec.delegation_depth)
                        .is_ok()
                    {
                        if let Some(node) = d.tasks.get(&tid).cloned() {
                            chosen.push(node);
                            inflight_tasks.insert(tid);
                        } else {
                            handle.governor.release_agent();
                        }
                    } else {
                        break;
                    }
                }
                chosen
            };

            for node in to_launch {
                let agent_id = format!(
                    "{}_{}",
                    node.assigned_role.as_str(),
                    &uuid::Uuid::new_v4().simple().to_string()[..6]
                );
                let agent_cancel = handle.cancel.child_token();
                if let Ok(mut d) = handle.dag.lock() {
                    let _ = d.mark_running(&node.task_id, &agent_id);
                    if let Some(ref cp) = checkpoint_path {
                        let _ = d.save_checkpoint(cp);
                    }
                }
                let dep_brief = self.build_dependency_brief(&handle, &node);
                let profile =
                    self.build_child_profile(&spec, &node, &agent_id, &spec.parent_permissions)?;
                let created_at = Utc::now().to_rfc3339();
                if let Ok(mut ags) = handle.agents.lock() {
                    ags.insert(
                        agent_id.clone(),
                        AgentSnapshot {
                            agent_id: agent_id.clone(),
                            parent_agent_id: Some("orchestrator".into()),
                            team_id: spec.team_id.clone(),
                            task_id: node.task_id.clone(),
                            role: node.assigned_role,
                            state: AgentState::Created,
                            objective: node.objective.clone(),
                            delegation_depth: profile.delegation_depth,
                            context_used_tokens: 0,
                            context_budget_tokens: profile.context_budget_tokens,
                            tokens_consumed: 0,
                            inference_wait_ms: 0,
                            tool_wait_ms: 0,
                            created_at: created_at.clone(),
                            updated_at: created_at.clone(),
                            last_error: None,
                            state_history: vec![(created_at, AgentState::Created)],
                            metadata: json!({}),
                        },
                    );
                }
                if let Ok(mut cs) = handle.agent_cancels.lock() {
                    cs.insert(agent_id.clone(), agent_cancel.clone());
                }
                let _ = handle.bus.emit(MessageDraft {
                    kind: HiveMessageKind::TaskAssignment,
                    from: "orchestrator".into(),
                    to: agent_id.clone(),
                    task_id: node.task_id.clone(),
                    summary: node.objective.clone(),
                    artifact_refs: node.artifact_refs.clone(),
                    payload: json!({
                        "role": node.assigned_role.as_str(),
                        "acceptance_criteria": node.acceptance_criteria,
                    }),
                });

                let rt = self.clone();
                let h = handle.clone();
                let max_steps = spec.max_steps_per_agent;
                let tid = node.task_id.clone();
                let role = node.assigned_role;
                let aid = agent_id.clone();
                join_set.spawn(async move {
                    let res = rt
                        .execute_agent_task(
                            h.clone(),
                            profile,
                            node,
                            dep_brief,
                            agent_cancel,
                            max_steps,
                        )
                        .await;
                    h.governor.release_agent();
                    if let Ok(mut cs) = h.agent_cancels.lock() {
                        cs.remove(&aid);
                    }
                    (tid, aid, role, res)
                });
            }

            if join_set.is_empty() {
                let deadlock = handle.dag.lock().ok().and_then(|d| d.is_deadlocked());
                if let Some(reason) = deadlock {
                    let _ = handle.bus.emit(MessageDraft {
                        kind: HiveMessageKind::ErrorReport,
                        from: "orchestrator".into(),
                        to: "orchestrator".into(),
                        task_id: "".into(),
                        summary: reason.clone(),
                        artifact_refs: vec![],
                        payload: json!({}),
                    });
                    handle.set_state(TeamRuntimeState::Failed);
                    return Ok(self.finalize_outcome(
                        &handle,
                        reason,
                        started.elapsed().as_millis() as u64,
                    ));
                }
                let any_ready = handle
                    .dag
                    .lock()
                    .map(|d| !d.ready_tasks().is_empty())
                    .unwrap_or(false);
                if any_ready {
                    // Wait briefly when governor temporarily blocked spawn (e.g. RAM/VRAM/concurrency)
                    let snap = handle.governor.snapshot();
                    if snap.usage.elapsed_secs >= snap.limits.max_wall_clock_secs
                        || snap.usage.spawned_agents >= snap.limits.max_total_agents
                    {
                        if let Ok(mut d) = handle.dag.lock() {
                            d.cancel_all("governor resource budget reached");
                        }
                        handle.set_state(TeamRuntimeState::Failed);
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    continue;
                }
                break;
            }

            if let Some(joined) = join_set.join_next().await {
                match joined {
                    Ok((_tid, _aid, _role, res)) => {
                        inflight_tasks.remove(&res.task_id);
                        self.handle_task_completion(
                            &handle,
                            &spec,
                            res,
                            checkpoint_path.as_deref(),
                        );
                    }
                    Err(e) => {
                        let _ = handle.bus.emit(MessageDraft {
                            kind: HiveMessageKind::ErrorReport,
                            from: "orchestrator".into(),
                            to: "orchestrator".into(),
                            task_id: "".into(),
                            summary: format!("Worker task panicked/aborted: {e}"),
                            artifact_refs: vec![],
                            payload: json!({}),
                        });
                    }
                }
            }
        }

        let (done, failed, cancelled, total) = handle
            .dag
            .lock()
            .map(|d| d.progress())
            .unwrap_or((0, 0, 0, 0));
        let final_state = if handle.cancel.is_cancelled() || cancelled > 0 && done == 0 {
            TeamRuntimeState::Cancelled
        } else if failed > 0 || done < total {
            TeamRuntimeState::Failed
        } else {
            TeamRuntimeState::Completed
        };
        handle.set_state(final_state);

        let final_summary = self.build_final_summary(&handle, final_state);
        Ok(self.finalize_outcome(&handle, final_summary, started.elapsed().as_millis() as u64))
    }

    fn build_child_profile(
        &self,
        spec: &TeamSpec,
        node: &TaskNode,
        agent_id: &str,
        parent_perms: &PermissionSet,
    ) -> Result<AgentProfile, String> {
        let role_ceiling = node.assigned_role.default_permissions();
        let child_perms = parent_perms.derive_child(&role_ceiling);
        if !parent_perms.can_grant_child(&child_perms) {
            return Err(format!(
                "Permission derivation violated ceiling for role {}",
                node.assigned_role.as_str()
            ));
        }
        Ok(AgentProfile {
            agent_id: agent_id.to_string(),
            parent_agent_id: Some("orchestrator".into()),
            team_id: spec.team_id.clone(),
            task_id: node.task_id.clone(),
            role: node.assigned_role,
            objective: node.objective.clone(),
            system_instructions: node.assigned_role.default_instructions().to_string(),
            capabilities: child_perms
                .allowed
                .iter()
                .map(|p| format!("{p:?}"))
                .collect(),
            permissions: child_perms,
            memory_scope: self.tool_ctx.memory_scope.clone(),
            context_budget_tokens: node.token_budget.max(DEFAULT_CONTEXT_BUDGET_TOKENS),
            inference_budget_tokens: DEFAULT_INFERENCE_BUDGET_TOKENS,
            timeout_secs: spec.limits.max_wall_clock_secs,
            delegation_depth: spec.delegation_depth,
            output_contract: if matches!(node.assigned_role, AgentRole::Reviewer | AgentRole::Qa) {
                "Start verdict line with `VERDICT: PASS` or `VERDICT: REVISE: <concrete defect>`."
                    .into()
            } else {
                "Return concise summary, verified evidence, changed files, and open issues.".into()
            },
            shared_model_ref: self.shared_model_ref.clone(),
        })
    }

    /// Compacts ONLY dependency summaries and `artifact_refs` — never copies parent conversation history.
    fn build_dependency_brief(&self, handle: &TeamHandle, node: &TaskNode) -> String {
        let mut lines = Vec::new();
        if let Ok(d) = handle.dag.lock() {
            for dep_id in &node.dependencies {
                if let Some(dep) = d.tasks.get(dep_id) {
                    let out = dep.partial_output.as_deref().unwrap_or("(no summary)");
                    let clipped: String = out.chars().take(1_200).collect();
                    lines.push(format!(
                        "- Dependency `{dep_id}` ({}): {clipped} | artifacts={:?}",
                        dep.assigned_role.as_str(),
                        dep.artifact_refs
                    ));
                }
            }
            if let Some(err) = &node.last_error {
                lines.push(format!(
                    "- Previous revision feedback (retry #{}): {err}",
                    node.retry_count
                ));
            }
        }
        if !node.inputs.is_empty() {
            lines.push(format!("- Inputs: {}", node.inputs.join(", ")));
        }
        lines.join("\n")
    }

    fn allowed_tool_defs(&self, perms: &PermissionSet) -> Vec<ToolDefinition> {
        let all = self
            .registry
            .definitions_for_categories(&perms.allowed_categories);
        all.iter()
            .filter(|def| {
                let Some(tool) = self.registry.get(&def.function.name) else {
                    return false;
                };
                tool_allowed_for_permissions(
                    &def.function.name,
                    tool.category(),
                    tool.risk(),
                    perms,
                )
                .is_ok()
            })
            .cloned()
            .collect()
    }

    async fn execute_agent_task(
        self: &Arc<Self>,
        handle: Arc<TeamHandle>,
        profile: AgentProfile,
        node: TaskNode,
        dep_brief: String,
        cancel: CancellationToken,
        max_steps: usize,
    ) -> AgentResult {
        let t_start = Instant::now();
        let aid = profile.agent_id.clone();
        let _ = handle.record_agent_state(&aid, AgentState::Ready, None);
        let _ = handle.record_agent_state(&aid, AgentState::Running, None);

        // Strictly isolated per-agent conversation context.
        let criteria_block = if node.acceptance_criteria.is_empty() {
            "(none specified)".to_string()
        } else {
            node.acceptance_criteria
                .iter()
                .map(|c| format!("- [LOCKED] {c}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let total_steps = max_steps.max(1);
        let sys_prompt = format!(
            "{}\n\nOutput contract: {}\nStep budget: {} steps max (do NOT run unnecessary workspace/shell probes when the objective can be answered or completed directly). Never alter locked acceptance criteria.",
            profile.system_instructions, profile.output_contract, total_steps
        );
        let user_prompt = format!(
            "Task ID: {}\nObjective: {}\n\nLocked Acceptance Criteria:\n{}\n\nDependency Context (compact):\n{}",
            node.task_id,
            node.objective,
            criteria_block,
            if dep_brief.is_empty() { "(none)" } else { &dep_brief }
        );
        let mut messages = vec![
            ChatMessage::system(sys_prompt),
            ChatMessage::user(user_prompt),
        ];
        let tool_defs = self.allowed_tool_defs(&profile.permissions);

        let priority = match profile.role {
            AgentRole::Orchestrator => InferencePriority::Orchestrator,
            AgentRole::Reviewer | AgentRole::Qa => InferencePriority::Verifier,
            AgentRole::Librarian | AgentRole::Optimizer => InferencePriority::Background,
            _ => InferencePriority::Worker,
        };

        let mut inf_wait_ms = 0u64;
        let mut tool_wait_ms = 0u64;
        let mut prompt_tokens = 0usize;
        let mut completion_tokens = 0usize;
        let mut empty_nudges = 0usize;
        let mut evidence = Vec::new();
        let mut artifact_ids = Vec::new();
        let mut tools_called: Vec<String> = Vec::new();

        for step in 0..total_steps {
            let is_final_step = step + 1 == total_steps && total_steps > 1;
            if is_final_step && !tools_called.is_empty() {
                messages.push(ChatMessage::user(
                    "Final step reached: do NOT call any more tools. Deliver your final grounded answer now based strictly on the evidence collected above.",
                ));
            }
            handle.wait_if_paused().await;
            if cancel.is_cancelled() {
                let _ = handle.record_agent_state(
                    &aid,
                    AgentState::Cancelled,
                    Some("cancelled".into()),
                );
                return AgentResult {
                    agent_id: aid,
                    role: profile.role,
                    task_id: node.task_id,
                    state: AgentState::Cancelled,
                    summary: "Cancelled before step completed".into(),
                    evidence,
                    changed_files: vec![],
                    open_issues: vec!["cancelled".into()],
                    artifact_ids,
                    prompt_tokens,
                    completion_tokens,
                    inference_wait_ms: inf_wait_ms,
                    tool_wait_ms,
                    total_ms: t_start.elapsed().as_millis() as u64,
                    error: Some("cancelled".into()),
                    finished_at: Utc::now().to_rfc3339(),
                };
            }

            let est_ctx: usize = messages.iter().map(estimate_message_tokens).sum();
            let _ = handle.record_agent_state(&aid, AgentState::WaitingForInference, None);
            let permit = match self.scheduler.acquire(&aid, priority, &cancel).await {
                Ok(p) => p,
                Err(e) => {
                    let st = if cancel.is_cancelled() {
                        AgentState::Cancelled
                    } else {
                        AgentState::Failed
                    };
                    let _ = handle.record_agent_state(&aid, st, Some(e.clone()));
                    return AgentResult::failed(&profile, e, t_start.elapsed().as_millis() as u64);
                }
            };
            inf_wait_ms = inf_wait_ms.saturating_add(permit.wait_ms);

            let active_tools: &[ToolDefinition] = if is_final_step && !tools_called.is_empty() {
                &[]
            } else {
                &tool_defs
            };
            let stream_cb: Box<dyn FnMut(StreamChunk) + Send> = Box::new(|_chunk| {});
            let call_res = self
                .backend
                .chat_stream_boxed(&messages, active_tools, cancel.clone(), stream_cb)
                .await;
            // Release single-flight inference permit IMMEDIATELY before any tool execution!
            drop(permit);

            let completion = match call_res {
                Ok(c) => c,
                Err(e) => {
                    let msg = e.to_string();
                    let _ = handle.record_agent_state(&aid, AgentState::Failed, Some(msg.clone()));
                    return AgentResult::failed(
                        &profile,
                        msg,
                        t_start.elapsed().as_millis() as u64,
                    );
                }
            };
            let _ = handle.record_agent_state(&aid, AgentState::Running, None);

            let ptok = if completion.timings.prompt_n > 0 {
                completion.timings.prompt_n as usize
            } else {
                est_ctx
            };
            let ctok = if completion.timings.predicted_n > 0 {
                completion.timings.predicted_n as usize
            } else {
                (completion.content.chars().count() / 3).max(1)
            };
            prompt_tokens = prompt_tokens.saturating_add(ptok);
            completion_tokens = completion_tokens.saturating_add(ctok);
            if let Err(budget_err) = handle.governor.record_tokens(ptok.saturating_add(ctok)) {
                let _ =
                    handle.record_agent_state(&aid, AgentState::Failed, Some(budget_err.clone()));
                return AgentResult::failed(
                    &profile,
                    budget_err,
                    t_start.elapsed().as_millis() as u64,
                );
            }
            handle.update_agent_metrics(
                &aid,
                est_ctx,
                prompt_tokens.saturating_add(completion_tokens),
                inf_wait_ms,
                tool_wait_ms,
            );

            // Reasoning-only / empty output guard: NEVER treat empty/reasoning-only as Completed!
            if completion.content.trim().is_empty() && completion.tool_calls.is_empty() {
                if empty_nudges < 1 {
                    empty_nudges += 1;
                    messages.push(ChatMessage::user(
                        "Your previous response had no final answer and no tool call (reasoning-only/empty). Provide a concrete final answer or valid tool call now.",
                    ));
                    continue;
                }
                let err = "incomplete_response: reasoning-only or empty output after retry";
                let _ = handle.record_agent_state(&aid, AgentState::Failed, Some(err.into()));
                return AgentResult {
                    agent_id: aid,
                    role: profile.role,
                    task_id: node.task_id,
                    state: AgentState::Failed,
                    summary: err.into(),
                    evidence,
                    changed_files: vec![],
                    open_issues: vec![err.into()],
                    artifact_ids,
                    prompt_tokens,
                    completion_tokens,
                    inference_wait_ms: inf_wait_ms,
                    tool_wait_ms,
                    total_ms: t_start.elapsed().as_millis() as u64,
                    error: Some(err.into()),
                    finished_at: Utc::now().to_rfc3339(),
                };
            }

            if !completion.tool_calls.is_empty() {
                messages.push(ChatMessage::assistant(
                    if completion.content.is_empty() {
                        None
                    } else {
                        Some(completion.content.clone())
                    },
                    if completion.reasoning.is_empty() {
                        None
                    } else {
                        Some(completion.reasoning.clone())
                    },
                    Some(completion.tool_calls.clone()),
                ));
                let _ = handle.record_agent_state(&aid, AgentState::WaitingForTool, None);
                let t_tool = Instant::now();
                for tc in &completion.tool_calls {
                    tools_called.push(tc.function.name.clone());
                }
                let (tool_msgs, step_ev, step_arts) = self
                    .execute_tool_batch(
                        &handle,
                        &profile,
                        &node.task_id,
                        &completion.tool_calls,
                        &cancel,
                    )
                    .await;
                tool_wait_ms = tool_wait_ms.saturating_add(t_tool.elapsed().as_millis() as u64);
                evidence.extend(step_ev);
                artifact_ids.extend(step_arts);
                messages.extend(tool_msgs);
                if let Ok(mut g) = handle.agents.lock() {
                    if let Some(snap) = g.get_mut(&aid) {
                        snap.metadata = json!({ "tools_called": tools_called });
                    }
                }
                let _ = handle.record_agent_state(&aid, AgentState::Running, None);
                handle.update_agent_metrics(
                    &aid,
                    est_ctx,
                    prompt_tokens.saturating_add(completion_tokens),
                    inf_wait_ms,
                    tool_wait_ms,
                );
                continue;
            }

            // Final grounded output received.
            let summary_text = completion.content.trim().to_string();
            let art_id = format!("art_{}_{}", node.task_id, step + 1);
            if let Ok(rec) = handle.workspace.publish_bytes(
                ArtifactSpec {
                    artifact_id: art_id.clone(),
                    agent_id: aid.clone(),
                    task_id: node.task_id.clone(),
                    format: "markdown".into(),
                    input_artifacts: node.artifact_refs.clone(),
                    summary: summary_text.chars().take(240).collect(),
                },
                format!("hive://{}/{}", handle.team_id, node.task_id),
                summary_text.as_bytes(),
            ) {
                let status = if matches!(profile.role, AgentRole::Reviewer | AgentRole::Qa) {
                    ArtifactVerification::Verified
                } else {
                    ArtifactVerification::PendingReview
                };
                let _ = handle.workspace.set_verification(&rec.artifact_id, status);
                artifact_ids.push(rec.artifact_id);
            }

            let _ = handle.record_agent_state(&aid, AgentState::Completed, None);
            return AgentResult {
                agent_id: aid,
                role: profile.role,
                task_id: node.task_id,
                state: AgentState::Completed,
                summary: summary_text,
                evidence,
                changed_files: vec![],
                open_issues: vec![],
                artifact_ids,
                prompt_tokens,
                completion_tokens,
                inference_wait_ms: inf_wait_ms,
                tool_wait_ms,
                total_ms: t_start.elapsed().as_millis() as u64,
                error: None,
                finished_at: Utc::now().to_rfc3339(),
            };
        }

        let err = format!("max_steps_per_agent ({total_steps}) reached without final output");
        let _ = handle.record_agent_state(&aid, AgentState::Failed, Some(err.clone()));
        AgentResult {
            agent_id: aid,
            role: profile.role,
            task_id: node.task_id,
            state: AgentState::Failed,
            summary: format!("Failed: {err}"),
            evidence,
            changed_files: vec![],
            open_issues: vec![err.clone()],
            artifact_ids,
            prompt_tokens,
            completion_tokens,
            inference_wait_ms: inf_wait_ms,
            tool_wait_ms,
            total_ms: t_start.elapsed().as_millis() as u64,
            error: Some(err),
            finished_at: Utc::now().to_rfc3339(),
        }
    }

    async fn execute_tool_batch(
        &self,
        handle: &Arc<TeamHandle>,
        profile: &AgentProfile,
        task_id: &str,
        calls: &[nine_protocol::ToolCall],
        cancel: &CancellationToken,
    ) -> (Vec<ChatMessage>, Vec<String>, Vec<String>) {
        // Split into parallel-safe read-only calls and locked sequential mutating calls.
        let mut ro_calls = Vec::new();
        let mut rw_calls = Vec::new();
        for tc in calls {
            let is_ro = self.registry.get(&tc.function.name).is_some_and(|t| {
                t.risk() == ToolRisk::ReadOnly && t.side_effect() == SideEffectClass::None
            });
            if is_ro {
                ro_calls.push(tc.clone());
            } else {
                rw_calls.push(tc.clone());
            }
        }

        let mut msgs = Vec::with_capacity(calls.len());
        let mut evidence = Vec::new();
        let mut arts = Vec::new();

        // Execute read-only calls concurrently via JoinSet.
        let mut ro_set = JoinSet::new();
        for tc in ro_calls {
            let reg = self.registry.clone();
            let ctx = self.tool_ctx.clone();
            let perms = profile.permissions.clone();
            let gov = handle.governor.clone();
            let c = cancel.clone();
            let aid = profile.agent_id.clone();
            let tid = task_id.to_string();
            let ws = handle.workspace.clone();
            ro_set.spawn(async move {
                run_one_tool(ToolRunReq {
                    registry: reg,
                    ctx,
                    perms,
                    governor: gov,
                    lock_opt: None,
                    workspace: ws,
                    agent_id: aid,
                    task_id: tid,
                    tc,
                    cancel: c,
                })
                .await
            });
        }
        while let Some(res) = ro_set.join_next().await {
            if let Ok((msg, ev, art)) = res {
                msgs.push(msg);
                if let Some(e) = ev {
                    evidence.push(e);
                }
                if let Some(a) = art {
                    arts.push(a);
                }
            }
        }

        // Execute mutating calls sequentially under narrowest resource lock.
        for tc in rw_calls {
            let parsed_args: Value =
                serde_json::from_str(&tc.function.arguments).unwrap_or_else(|_| json!({}));
            let lock_opt = self.registry.get(&tc.function.name).and_then(|t| {
                self.locks
                    .lock_for_tool(&tc.function.name, &parsed_args, t.risk(), t.side_effect())
            });
            let (msg, ev, art) = run_one_tool(ToolRunReq {
                registry: self.registry.clone(),
                ctx: self.tool_ctx.clone(),
                perms: profile.permissions.clone(),
                governor: handle.governor.clone(),
                lock_opt,
                workspace: handle.workspace.clone(),
                agent_id: profile.agent_id.clone(),
                task_id: task_id.to_string(),
                tc,
                cancel: cancel.clone(),
            })
            .await;
            msgs.push(msg);
            if let Some(e) = ev {
                evidence.push(e);
            }
            if let Some(a) = art {
                arts.push(a);
            }
        }
        (msgs, evidence, arts)
    }

    fn handle_task_completion(
        &self,
        handle: &Arc<TeamHandle>,
        spec: &TeamSpec,
        res: AgentResult,
        checkpoint_path: Option<&Path>,
    ) {
        let task_id = res.task_id.as_str();
        let agent_id = res.agent_id.as_str();
        let role = res.role;
        if let Ok(mut rs) = handle.results.lock() {
            rs.push(res.clone());
        }

        // Check independent review verdict when Reviewer/Qa targets a worker task.
        if spec.enable_review_loop
            && res.state == AgentState::Completed
            && matches!(role, AgentRole::Reviewer | AgentRole::Qa)
        {
            if let Some(target_tid) = spec.review_targets.get(task_id) {
                if let Some(defect) = parse_revision_verdict(&res.summary) {
                    let retry_ok = {
                        let next_retry = handle
                            .dag
                            .lock()
                            .ok()
                            .and_then(|d| d.tasks.get(target_tid).map(|t| t.retry_count + 1))
                            .unwrap_or(usize::MAX);
                        handle.governor.check_retry(next_retry).is_ok()
                    };
                    if retry_ok {
                        if let Ok(mut d) = handle.dag.lock() {
                            if let Some(target_arts) =
                                d.tasks.get(target_tid).map(|t| t.artifact_refs.clone())
                            {
                                for aid in target_arts {
                                    let _ = handle
                                        .workspace
                                        .set_verification(&aid, ArtifactVerification::Rejected);
                                }
                            }
                            let _ = d.request_revision(target_tid, defect.clone());
                            // Reset reviewer node to Pending so it re-verifies the revised output.
                            if let Some(rev_node) = d.tasks.get_mut(task_id) {
                                rev_node.status = TaskStatus::Pending;
                            }
                            if let Some(cp) = checkpoint_path {
                                let _ = d.save_checkpoint(cp);
                            }
                        }
                        let _ = handle.bus.emit(MessageDraft {
                            kind: HiveMessageKind::RevisionRequest,
                            from: agent_id.into(),
                            to: target_tid.clone(),
                            task_id: target_tid.clone(),
                            summary: defect,
                            artifact_refs: res.artifact_ids.clone(),
                            payload: json!({ "reviewer_task": task_id }),
                        });
                        return;
                    }
                } else {
                    // Reviewer/QA passed -> mark target artifacts Verified (+ optional Librarian store).
                    if let Ok(d) = handle.dag.lock() {
                        if let Some(target) = d.tasks.get(target_tid) {
                            for aid in &target.artifact_refs {
                                let _ = handle
                                    .workspace
                                    .set_verification(aid, ArtifactVerification::Verified);
                            }
                            if spec.persist_verified_to_memory {
                                let summary = target.partial_output.clone().unwrap_or_default();
                                if !summary.is_empty() {
                                    let _ = self.tool_ctx.store.memory_store(MemoryCreate {
                                        scope: self.tool_ctx.memory_scope.clone(),
                                        layer: "semantic".into(),
                                        category: "hive_verified".into(),
                                        title: format!("HIVE verified: {target_tid}"),
                                        content: summary.chars().take(1_500).collect(),
                                        tags: vec!["hive".into(), "verified".into()],
                                        importance: 6,
                                        pinned: false,
                                        source: format!("hive://{}/{}", spec.team_id, target_tid),
                                        confidence: 0.9,
                                        expires_at: None,
                                    });
                                }
                            }
                        }
                    }
                    let _ = handle.bus.emit(MessageDraft {
                        kind: HiveMessageKind::ReviewResult,
                        from: agent_id.into(),
                        to: target_tid.clone(),
                        task_id: target_tid.clone(),
                        summary: "PASS".into(),
                        artifact_refs: res.artifact_ids.clone(),
                        payload: json!({ "reviewer_task": task_id, "verdict": "pass" }),
                    });
                }
            }
        }

        if let Ok(mut d) = handle.dag.lock() {
            match res.state {
                AgentState::Completed => {
                    let _ =
                        d.mark_completed(task_id, res.summary.clone(), res.artifact_ids.clone());
                    let _ = handle.bus.emit(MessageDraft {
                        kind: HiveMessageKind::TaskCompleted,
                        from: agent_id.into(),
                        to: "orchestrator".into(),
                        task_id: task_id.into(),
                        summary: res.summary.chars().take(240).collect(),
                        artifact_refs: res.artifact_ids,
                        payload: json!({
                            "prompt_tokens": res.prompt_tokens,
                            "completion_tokens": res.completion_tokens,
                            "inference_wait_ms": res.inference_wait_ms,
                            "tool_wait_ms": res.tool_wait_ms,
                        }),
                    });
                }
                AgentState::Cancelled => {
                    d.cancel_all("task cancelled");
                }
                _ => {
                    let err = res
                        .error
                        .clone()
                        .unwrap_or_else(|| "agent failed without detail".into());
                    let _ = d.mark_failed(task_id, err.clone());
                    let _ = handle.bus.emit(MessageDraft {
                        kind: HiveMessageKind::TaskFailed,
                        from: agent_id.into(),
                        to: "orchestrator".into(),
                        task_id: task_id.into(),
                        summary: err,
                        artifact_refs: res.artifact_ids,
                        payload: json!({}),
                    });
                }
            }
            if let Some(cp) = checkpoint_path {
                let _ = d.save_checkpoint(cp);
            }
        }
    }

    fn build_final_summary(&self, handle: &TeamHandle, state: TeamRuntimeState) -> String {
        let mut sections = Vec::new();
        sections.push(format!(
            "HIVE team `{}` finished with state `{:?}`.",
            handle.team_id, state
        ));
        if let Ok(d) = handle.dag.lock() {
            for (tid, node) in &d.tasks {
                let out = node
                    .partial_output
                    .as_deref()
                    .or(node.last_error.as_deref())
                    .unwrap_or("(no output)");
                let clipped: String = out.chars().take(400).collect();
                sections.push(format!(
                    "- `{tid}` ({}, {:?}): {clipped}",
                    node.assigned_role.as_str(),
                    node.status
                ));
            }
        }
        sections.join("\n")
    }

    fn finalize_outcome(
        &self,
        handle: &TeamHandle,
        final_summary: String,
        wall_ms: u64,
    ) -> TeamRunOutcome {
        let results = handle.results.lock().map(|r| r.clone()).unwrap_or_default();
        let inference_wait_ms: u64 = results.iter().map(|r| r.inference_wait_ms).sum();
        let tool_wait_ms: u64 = results.iter().map(|r| r.tool_wait_ms).sum();
        let governor = handle.governor.snapshot();
        TeamRunOutcome {
            team_id: handle.team_id.clone(),
            goal: handle.goal.clone(),
            mode: handle.mode,
            state: handle
                .state
                .lock()
                .map(|g| *g)
                .unwrap_or(TeamRuntimeState::Failed),
            final_summary,
            dag: handle
                .dag
                .lock()
                .map(|d| d.clone())
                .unwrap_or_else(|_| TaskDag::new(&handle.team_id)),
            agents: handle
                .agents
                .lock()
                .map(|m| m.values().cloned().collect())
                .unwrap_or_default(),
            results,
            artifacts: handle.workspace.list(),
            messages: handle.bus.recent(200),
            total_tokens: governor.usage.total_tokens,
            governor,
            scheduler: self.scheduler.stats(),
            wall_ms,
            inference_wait_ms,
            tool_wait_ms,
        }
    }
}

struct ToolRunReq {
    registry: Arc<ToolRegistry>,
    ctx: ToolContext,
    perms: PermissionSet,
    governor: ResourceGovernor,
    lock_opt: Option<(String, Arc<tokio::sync::Mutex<()>>)>,
    workspace: SharedWorkspace,
    agent_id: String,
    task_id: String,
    tc: nine_protocol::ToolCall,
    cancel: CancellationToken,
}

async fn run_one_tool(req: ToolRunReq) -> (ChatMessage, Option<String>, Option<String>) {
    let ToolRunReq {
        registry,
        ctx,
        perms,
        governor,
        lock_opt,
        workspace,
        agent_id,
        task_id,
        tc,
        cancel,
    } = req;
    let name = tc.function.name.clone();
    let Some(tool) = registry.get(&name) else {
        return (
            ChatMessage::tool(tc.id, &name, format!("Error: unknown tool '{name}'")),
            None,
            None,
        );
    };
    if let Err(deny_reason) =
        tool_allowed_for_permissions(&name, tool.category(), tool.risk(), &perms)
    {
        return (
            ChatMessage::tool(tc.id, &name, format!("PERMISSION_DENIED: {deny_reason}")),
            None,
            None,
        );
    }
    if let Err(gov_err) = governor.record_tool_call(is_external_api_tool(&name), 0.0) {
        return (
            ChatMessage::tool(tc.id, &name, format!("GOVERNOR_DENIED: {gov_err}")),
            None,
            None,
        );
    }
    let args: Value = match serde_json::from_str(&tc.function.arguments) {
        Ok(v) => v,
        Err(e) => {
            return (
                ChatMessage::tool(tc.id, &name, format!("INVALID_JSON_ARGS: {e}")),
                None,
                None,
            );
        }
    };

    let _guard = match lock_opt {
        Some((_k, mtx)) => Some(mtx.lock_owned().await),
        None => None,
    };

    let res = tool.execute_cancellable(args, &ctx, cancel).await;
    match res {
        Ok(out) => {
            let mut art_id = None;
            if let Some(ref p) = out.artifact_path {
                let pb = PathBuf::from(p);
                if pb.is_file() {
                    let id = format!("file_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
                    if let Ok(rec) = workspace.publish_file(
                        ArtifactSpec {
                            artifact_id: id,
                            agent_id,
                            task_id,
                            format: pb
                                .extension()
                                .and_then(|e| e.to_str())
                                .unwrap_or("bin")
                                .to_string(),
                            input_artifacts: vec![],
                            summary: format!("Generated by {name}"),
                        },
                        &pb,
                    ) {
                        art_id = Some(rec.artifact_id);
                    }
                }
            }
            let clipped: String = out.content.chars().take(8_000).collect();
            let ev = Some(format!("{name}: ok={}", out.ok));
            (ChatMessage::tool(tc.id, &name, clipped), ev, art_id)
        }
        Err(e) => (
            ChatMessage::tool(tc.id, &name, format!("TOOL_ERROR ({name}): {e}")),
            Some(format!("{name}: error")),
            None,
        ),
    }
}

/// Parses `VERDICT: REVISE: <reason>` from independent Reviewer/QA outputs.
pub fn parse_revision_verdict(text: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        let upper = trimmed.to_ascii_uppercase();
        if let Some(pos) = upper.find("VERDICT: REVISE:") {
            let reason = trimmed[pos + "VERDICT: REVISE:".len()..].trim();
            return Some(if reason.is_empty() {
                "revision requested by reviewer".into()
            } else {
                reason.to_string()
            });
        }
        if upper.contains("VERDICT: REVISE") {
            return Some(trimmed.to_string());
        }
    }
    None
}
