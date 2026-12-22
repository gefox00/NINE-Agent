//! PROJECT SEPT — HIVE Stage 1 Core Types:
//! Agent IDs, 13 specialist roles, checked 12-state lifecycle machine,
//! adaptive execution modes, permission subsetting, and isolated AgentProfile/AgentResult contracts.

use chrono::Utc;
use nine_protocol::{ToolCategory, ToolRisk};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

/// All 13 specialist roles defined for HIVE.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    Orchestrator,
    Planner,
    Researcher,
    Analyst,
    Architect,
    Developer,
    Modeler,
    VisionAnalyst,
    UnityEngineer,
    Reviewer,
    Qa,
    Librarian,
    Optimizer,
}

impl AgentRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Orchestrator => "orchestrator",
            Self::Planner => "planner",
            Self::Researcher => "researcher",
            Self::Analyst => "analyst",
            Self::Architect => "architect",
            Self::Developer => "developer",
            Self::Modeler => "modeler",
            Self::VisionAnalyst => "vision_analyst",
            Self::UnityEngineer => "unity_engineer",
            Self::Reviewer => "reviewer",
            Self::Qa => "qa",
            Self::Librarian => "librarian",
            Self::Optimizer => "optimizer",
        }
    }

    pub fn default_instructions(&self) -> &'static str {
        match self {
            Self::Orchestrator => {
                "You are SEPT Orchestrator. Decompose user goals, coordinate specialists with minimal context overhead, verify independent review/QA outputs, and deliver grounded answers."
            }
            Self::Planner => {
                "You are Planner. Produce a minimal acyclic task DAG with dependencies, locked acceptance criteria, risk notes, and concrete success conditions."
            }
            Self::Researcher => {
                "You are Researcher. Gather primary sources, repos, papers, and reference images using read-only tools. Always cite exact URLs and flag failed searches honestly."
            }
            Self::Analyst => {
                "You are Analyst. Distinguish target entities from lookalikes, detect contradictions and information gaps, and distill verified facts concisely."
            }
            Self::Architect => {
                "You are Architect. Define interfaces, proportions/specs, AEL invariants, and technology choices without implementing unrequested extras."
            }
            Self::Developer => {
                "You are Developer. Implement minimal, scoped, tested code changes inside the assigned workspace scope without relaxing evaluation criteria."
            }
            Self::Modeler => {
                "You are Modeler. Author clean-room parametric Blender models, renders, and GLB/FBX/STL exports with non_manifold=0 targets."
            }
            Self::VisionAnalyst => {
                "You are Vision Analyst. Inspect reference/rendered PNGs honestly. Separate mechanical pixel metrics from semantic VLM critique; never claim vision when unavailable."
            }
            Self::UnityEngineer => {
                "You are Unity Engineer. Work strictly inside isolated test Unity projects (never modify registered VCC user projects or upload to VRChat)."
            }
            Self::Reviewer => {
                "You are Independent Reviewer (read-only). Audit outputs strictly against locked acceptance criteria and measured evidence; issue RevisionRequest on any defect."
            }
            Self::Qa => {
                "You are QA Engineer. Execute automated unit/integration/batchmode/geometry checks in isolated environments and report exact measured results."
            }
            Self::Librarian => {
                "You are Librarian. Store only verified facts, provenance-tagged documents, and tested experiences into RAG/memory; never persist guesses."
            }
            Self::Optimizer => {
                "You are Optimizer. Identify measured bottlenecks (tokens, latency, VRAM, mesh complexity) and propose targeted, verifiable improvements."
            }
        }
    }

    /// Least-privilege default permission ceiling for each specialist role.
    pub fn default_permissions(&self) -> PermissionSet {
        let mut perms = BTreeSet::new();
        let mut cats = BTreeSet::new();
        let max_risk = match self {
            Self::Orchestrator => {
                perms.extend([
                    Permission::ReadWorkspace,
                    Permission::WebResearch,
                    Permission::Delegate,
                    Permission::WriteWorkspace,
                    Permission::WriteMemory,
                ]);
                cats.extend([
                    ToolCategory::Core,
                    ToolCategory::Memory,
                    ToolCategory::Research,
                    ToolCategory::Mcp,
                ]);
                ToolRisk::WorkspaceEdit
            }
            Self::Planner | Self::Analyst | Self::Architect | Self::Reviewer | Self::Optimizer => {
                perms.insert(Permission::ReadWorkspace);
                cats.extend([
                    ToolCategory::Core,
                    ToolCategory::Filesystem,
                    ToolCategory::Research,
                ]);
                ToolRisk::ReadOnly
            }
            Self::Researcher => {
                perms.extend([Permission::ReadWorkspace, Permission::WebResearch]);
                cats.extend([
                    ToolCategory::Core,
                    ToolCategory::Research,
                    ToolCategory::Mcp,
                ]);
                ToolRisk::ReadOnly
            }
            Self::VisionAnalyst => {
                perms.insert(Permission::ReadWorkspace);
                cats.extend([ToolCategory::Core, ToolCategory::Maker]);
                ToolRisk::ReadOnly
            }
            Self::Developer => {
                perms.extend([
                    Permission::ReadWorkspace,
                    Permission::WriteWorkspace,
                    Permission::RunTests,
                ]);
                cats.extend([
                    ToolCategory::Core,
                    ToolCategory::Filesystem,
                    ToolCategory::Git,
                    ToolCategory::Shell,
                ]);
                ToolRisk::SystemAction
            }
            Self::Modeler => {
                perms.extend([
                    Permission::ReadWorkspace,
                    Permission::WriteWorkspace,
                    Permission::BlenderExec,
                ]);
                cats.extend([
                    ToolCategory::Core,
                    ToolCategory::Filesystem,
                    ToolCategory::Maker,
                ]);
                ToolRisk::SystemAction
            }
            Self::UnityEngineer => {
                perms.extend([
                    Permission::ReadWorkspace,
                    Permission::WriteWorkspace,
                    Permission::UnityBatchExec,
                ]);
                cats.extend([
                    ToolCategory::Core,
                    ToolCategory::Filesystem,
                    ToolCategory::Maker,
                ]);
                ToolRisk::SystemAction
            }
            Self::Qa => {
                perms.extend([
                    Permission::ReadWorkspace,
                    Permission::RunTests,
                    Permission::BlenderExec,
                    Permission::UnityBatchExec,
                ]);
                cats.extend([
                    ToolCategory::Core,
                    ToolCategory::Filesystem,
                    ToolCategory::Shell,
                    ToolCategory::Maker,
                ]);
                ToolRisk::SystemAction
            }
            Self::Librarian => {
                perms.extend([Permission::ReadWorkspace, Permission::WriteMemory]);
                cats.extend([
                    ToolCategory::Core,
                    ToolCategory::Memory,
                    ToolCategory::Research,
                ]);
                ToolRisk::WorkspaceEdit
            }
        };
        PermissionSet {
            allowed: perms,
            allowed_categories: cats,
            max_tool_risk: max_risk,
        }
    }

    pub fn is_read_only(&self) -> bool {
        matches!(
            self,
            Self::Planner
                | Self::Researcher
                | Self::Analyst
                | Self::Architect
                | Self::VisionAnalyst
                | Self::Reviewer
                | Self::Optimizer
        )
    }
}

/// Explicit 12-state HIVE agent lifecycle model with transition enforcement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Created,
    Ready,
    Planning,
    Running,
    WaitingForInference,
    WaitingForTool,
    WaitingForDependency,
    WaitingForApproval,
    Reviewing,
    Completed,
    Failed,
    Cancelled,
}

impl AgentState {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }

    /// Validates legal state transitions (prevents invalid jumps such as Completed -> Running).
    pub fn can_transition_to(self, next: AgentState) -> bool {
        if self == next {
            return true;
        }
        if self.is_terminal() {
            return false;
        }
        matches!(
            (self, next),
            (Self::Created, Self::Ready | Self::Cancelled | Self::Failed)
                | (
                    Self::Ready,
                    Self::Planning
                        | Self::Running
                        | Self::WaitingForDependency
                        | Self::WaitingForInference
                        | Self::Cancelled
                        | Self::Failed
                )
                | (
                    Self::Planning,
                    Self::Running
                        | Self::WaitingForInference
                        | Self::WaitingForDependency
                        | Self::Failed
                        | Self::Cancelled
                )
                | (
                    Self::Running,
                    Self::WaitingForInference
                        | Self::WaitingForTool
                        | Self::WaitingForDependency
                        | Self::WaitingForApproval
                        | Self::Reviewing
                        | Self::Completed
                        | Self::Failed
                        | Self::Cancelled
                )
                | (
                    Self::WaitingForInference,
                    Self::Running
                        | Self::Reviewing
                        | Self::Planning
                        | Self::Failed
                        | Self::Cancelled
                )
                | (
                    Self::WaitingForTool,
                    Self::Running | Self::WaitingForApproval | Self::Failed | Self::Cancelled
                )
                | (
                    Self::WaitingForDependency,
                    Self::Ready | Self::Running | Self::Failed | Self::Cancelled
                )
                | (
                    Self::WaitingForApproval,
                    Self::Running | Self::WaitingForTool | Self::Failed | Self::Cancelled
                )
                | (
                    Self::Reviewing,
                    Self::Running | Self::Completed | Self::Failed | Self::Cancelled
                )
        )
    }
}

/// Adaptive team execution mode (Single remains zero-overhead default for simple requests).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HiveExecutionMode {
    #[default]
    Single,
    Assisted,
    Team,
    Research,
    Review,
}

impl HiveExecutionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Assisted => "assisted",
            Self::Team => "team",
            Self::Research => "research",
            Self::Review => "review",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "single" => Some(Self::Single),
            "assisted" => Some(Self::Assisted),
            "team" => Some(Self::Team),
            "research" => Some(Self::Research),
            "review" => Some(Self::Review),
            _ => None,
        }
    }
}

/// Zero-LLM deterministic selector recommending the lightest HIVE mode suited to `prompt`.
pub fn recommend_hive_mode(prompt: &str) -> HiveExecutionMode {
    let p = prompt.to_lowercase();
    let len = prompt.chars().count();
    let has = |keys: &[&str]| keys.iter().any(|k| p.contains(k));

    if has(&["review", "audit", "qa", "レビュー", "監査", "検証して"])
        && !has(&["実装", "作って", "build", "create"])
    {
        return HiveExecutionMode::Review;
    }
    if has(&[
        "research",
        "compare",
        "survey",
        "調査",
        "調べて",
        "比較",
        "リサーチ",
        "参考文献",
    ]) && !has(&["blender", "unity", "実装して", "implement"])
    {
        return HiveExecutionMode::Research;
    }
    if has(&[
        "unity",
        "vrchat",
        "blender",
        "ez-8",
        "ez8",
        "multi-agent",
        "team",
        "hive",
        "architecture",
        "設計から",
        "再制作",
        "協調",
        "フル",
        "エンドツーエンド",
    ]) || (len > 220 && has(&["実装", "設計", "テスト", "build", "test", "implement"]))
    {
        return HiveExecutionMode::Team;
    }
    if len > 110
        || has(&[
            "refactor",
            "debug",
            "investigate",
            "リファクタ",
            "デバッグ",
            "テスト追加",
        ])
    {
        return HiveExecutionMode::Assisted;
    }
    HiveExecutionMode::Single
}

/// Granular capabilities for least-privilege delegation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    ReadWorkspace,
    WriteWorkspace,
    WebResearch,
    RunTests,
    BlenderExec,
    UnityBatchExec,
    WriteMemory,
    Delegate,
    // Always require explicit human approval (never auto-granted to subagents)
    ProductionChange,
    ExternalPublish,
    VrcUpload,
    PaidApi,
    AuthChange,
    ProtectedSpecEdit,
    DestructiveFs,
    SecretEgress,
}

impl Permission {
    pub fn requires_human_approval(&self) -> bool {
        matches!(
            self,
            Self::ProductionChange
                | Self::ExternalPublish
                | Self::VrcUpload
                | Self::PaidApi
                | Self::AuthChange
                | Self::ProtectedSpecEdit
                | Self::DestructiveFs
                | Self::SecretEgress
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionSet {
    pub allowed: BTreeSet<Permission>,
    pub allowed_categories: BTreeSet<ToolCategory>,
    pub max_tool_risk: ToolRisk,
}

impl PermissionSet {
    /// Strict intersection: a child agent can NEVER gain a permission, category, or risk tier
    /// absent from its parent, and NEVER auto-receives human-approval-gated permissions.
    pub fn derive_child(&self, requested: &PermissionSet) -> PermissionSet {
        let allowed = self
            .allowed
            .intersection(&requested.allowed)
            .copied()
            .filter(|p| !p.requires_human_approval())
            .collect();
        let allowed_categories = self
            .allowed_categories
            .intersection(&requested.allowed_categories)
            .copied()
            .collect();
        let risk_rank = |r: ToolRisk| match r {
            ToolRisk::ReadOnly => 0u8,
            ToolRisk::WorkspaceEdit => 1u8,
            ToolRisk::SystemAction => 2u8,
        };
        let max_tool_risk = if risk_rank(requested.max_tool_risk) <= risk_rank(self.max_tool_risk) {
            requested.max_tool_risk
        } else {
            self.max_tool_risk
        };
        PermissionSet {
            allowed,
            allowed_categories,
            max_tool_risk,
        }
    }

    pub fn allows(&self, perm: Permission) -> bool {
        !perm.requires_human_approval() && self.allowed.contains(&perm)
    }

    pub fn can_grant_child(&self, child: &PermissionSet) -> bool {
        child
            .allowed
            .iter()
            .all(|p| !p.requires_human_approval() && self.allowed.contains(p))
            && child
                .allowed_categories
                .iter()
                .all(|c| self.allowed_categories.contains(c))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentProfile {
    pub agent_id: String,
    pub parent_agent_id: Option<String>,
    pub team_id: String,
    pub task_id: String,
    pub role: AgentRole,
    pub objective: String,
    pub system_instructions: String,
    pub capabilities: Vec<String>,
    pub permissions: PermissionSet,
    pub memory_scope: String,
    pub context_budget_tokens: usize,
    pub inference_budget_tokens: usize,
    pub timeout_secs: u64,
    pub delegation_depth: usize,
    pub output_contract: String,
    /// Shared model identifier (never triggers a duplicate model load).
    pub shared_model_ref: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentResult {
    pub agent_id: String,
    pub role: AgentRole,
    pub task_id: String,
    pub state: AgentState,
    pub summary: String,
    pub evidence: Vec<String>,
    pub changed_files: Vec<String>,
    pub open_issues: Vec<String>,
    pub artifact_ids: Vec<String>,
    pub prompt_tokens: usize,
    pub completion_tokens: usize,
    pub inference_wait_ms: u64,
    pub tool_wait_ms: u64,
    pub total_ms: u64,
    pub error: Option<String>,
    pub finished_at: String,
}

impl AgentResult {
    pub fn failed(profile: &AgentProfile, err: impl Into<String>, total_ms: u64) -> Self {
        let msg = err.into();
        Self {
            agent_id: profile.agent_id.clone(),
            role: profile.role,
            task_id: profile.task_id.clone(),
            state: AgentState::Failed,
            summary: format!("Failed: {msg}"),
            evidence: Vec::new(),
            changed_files: Vec::new(),
            open_issues: vec![msg.clone()],
            artifact_ids: Vec::new(),
            prompt_tokens: 0,
            completion_tokens: 0,
            inference_wait_ms: 0,
            tool_wait_ms: 0,
            total_ms,
            error: Some(msg),
            finished_at: Utc::now().to_rfc3339(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentSnapshot {
    pub agent_id: String,
    pub parent_agent_id: Option<String>,
    pub team_id: String,
    pub task_id: String,
    pub role: AgentRole,
    pub state: AgentState,
    pub objective: String,
    pub delegation_depth: usize,
    pub context_used_tokens: usize,
    pub context_budget_tokens: usize,
    pub tokens_consumed: usize,
    pub inference_wait_ms: u64,
    pub tool_wait_ms: u64,
    pub created_at: String,
    pub updated_at: String,
    pub last_error: Option<String>,
    pub state_history: Vec<(String, AgentState)>,
    pub metadata: Value,
}
