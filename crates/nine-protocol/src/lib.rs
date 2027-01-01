//! Shared protocol types for NINE-Agent v0.2.0.
//! Covers explicit session/turn execution requests, turn lifecycle states, sequenced events,
//! structured context budget & summaries, tool categories/modes, typed error categories,
//! rich persistent memory entries, and NINE-Core backend capabilities/telemetry.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// Approval policy governing tool execution safety (Codex/Cline inspired).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApprovalMode {
    /// Ask before any mutating/external tool (file write, shell, PC-use, browser mutation).
    Suggest,
    /// Auto-approve workspace file edits/reads/memory; ask before shell, PC-use, browser click/type.
    #[default]
    AutoEdit,
    /// Autonomous execution within workspace & safe denylist.
    FullAuto,
}

impl ApprovalMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Suggest => "suggest",
            Self::AutoEdit => "auto-edit",
            Self::FullAuto => "full-auto",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "suggest" | "ask" | "untrusted" => Some(Self::Suggest),
            "auto-edit" | "autoedit" | "on-request" => Some(Self::AutoEdit),
            "full-auto" | "fullauto" | "auto" | "never" => Some(Self::FullAuto),
            _ => None,
        }
    }

    /// Strictness rank: higher is stricter (asks more often).
    pub fn strictness(&self) -> u8 {
        match self {
            Self::Suggest => 2,
            Self::AutoEdit => 1,
            Self::FullAuto => 0,
        }
    }

    /// True when moving `self -> next` relaxes the approval policy
    /// (fewer human confirmations). Relaxations require the M1
    /// two-step confirmation gate; tightenings apply immediately.
    pub fn is_relaxation_to(&self, next: Self) -> bool {
        next.strictness() < self.strictness()
    }
}

/// Risk level of a tool call for approval evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolRisk {
    /// Pure read / query / screenshot / memory search.
    ReadOnly,
    /// Mutates files inside workspace or memory entries.
    WorkspaceEdit,
    /// Executes shell commands, OS input (PC-Use), browser interaction, or external side effects.
    SystemAction,
}

/// Explicit side-effect classification for resource arbitration and recovery safety.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SideEffectClass {
    #[default]
    None,
    WorkspaceFile,
    MemoryWrite,
    ProcessExec,
    DesktopInput,
    BrowserState,
    EngineConfig,
    ExternalMcp,
}

/// Functional category for dynamic tool selection (Phase 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCategory {
    Core,
    Memory,
    Filesystem,
    Git,
    Shell,
    Browser,
    Desktop,
    Research,
    Mcp,
    NineCore,
    Maker,
}

impl ToolCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Memory => "memory",
            Self::Filesystem => "filesystem",
            Self::Git => "git",
            Self::Shell => "shell",
            Self::Browser => "browser",
            Self::Desktop => "desktop",
            Self::Research => "research",
            Self::Mcp => "mcp",
            Self::NineCore => "nine_core",
            Self::Maker => "maker",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "core" => Some(Self::Core),
            "memory" | "mem" => Some(Self::Memory),
            "filesystem" | "fs" | "files" => Some(Self::Filesystem),
            "git" => Some(Self::Git),
            "shell" | "cmd" | "terminal" => Some(Self::Shell),
            "browser" | "web" | "cdp" => Some(Self::Browser),
            "desktop" | "pcuse" | "pc" => Some(Self::Desktop),
            "research" => Some(Self::Research),
            "mcp" => Some(Self::Mcp),
            "nine_core" | "ninecore" | "engine" | "gpu" => Some(Self::NineCore),
            "maker" | "cad" | "3d" => Some(Self::Maker),
            _ => None,
        }
    }
}

/// Execution mode governing dynamic tool selection without weakening approval safety.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    /// Automatically selects a minimal relevant toolset per task and allows on-demand expansion.
    #[default]
    Auto,
    /// Pure chat mode (zero tool schemas sent for fastest TTFT on local GPUs).
    Chat,
    /// Software engineering toolset (Core + Filesystem + Git + Shell + Memory).
    Coding,
    /// Research/web toolset (Core + Browser + Research + Memory).
    Research,
    /// Windows desktop automation toolset (Core + Desktop + Memory).
    Desktop,
    /// CAD / 3D printing / electronics maker toolset (Core + Filesystem + Shell + Maker + Memory).
    Maker,
    /// System/engine maintenance toolset (Core + NineCore + Shell + Memory).
    Maintenance,
    /// Legacy full-toolset mode sending all registered tools every turn.
    AllTools,
}

impl ExecutionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Chat => "chat",
            Self::Coding => "coding",
            Self::Research => "research",
            Self::Desktop => "desktop",
            Self::Maker => "maker",
            Self::Maintenance => "maintenance",
            Self::AllTools => "all_tools",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "chat" => Some(Self::Chat),
            "coding" | "code" => Some(Self::Coding),
            "research" | "web" => Some(Self::Research),
            "desktop" | "pc" | "pcuse" => Some(Self::Desktop),
            "maker" | "cad" => Some(Self::Maker),
            "maintenance" | "ops" => Some(Self::Maintenance),
            "all_tools" | "all-tools" | "all" | "full" => Some(Self::AllTools),
            _ => None,
        }
    }
}

/// Decision returned by user/UI for a pending approval prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    ApproveOnce,
    ApproveAlwaysForTool,
    Deny,
}

/// Explicit lifecycle state of a turn (Phase 5).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnState {
    #[default]
    Idle,
    Queued,
    Running,
    WaitingForApproval,
    #[serde(alias = "tool_execution")]
    ExecutingTool,
    Compacting,
    Retrying,
    Cancelling,
    Cancelled,
    Completed,
    AwaitingUser,
    IncompleteResponse,
    Failed,
    Interrupted,
}

impl TurnState {
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            Self::Queued
                | Self::Running
                | Self::WaitingForApproval
                | Self::ExecutingTool
                | Self::Compacting
                | Self::Retrying
                | Self::Cancelling
        )
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Queued => "queued",
            Self::Running => "running",
            Self::WaitingForApproval => "waiting_for_approval",
            Self::ExecutingTool => "executing_tool",
            Self::Compacting => "compacting",
            Self::Retrying => "retrying",
            Self::Cancelling => "cancelling",
            Self::Cancelled => "cancelled",
            Self::Completed => "completed",
            Self::AwaitingUser => "awaiting_user",
            Self::IncompleteResponse => "incomplete_response",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
        }
    }
}

/// Metadata for a user-attached file sent alongside a turn (backward-compatible optional list).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileAttachment {
    pub id: String,
    pub filename: String,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default)]
    pub size_bytes: usize,
    #[serde(default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extracted_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_data_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub learned_doc_id: Option<i64>,
}

/// Desktop per-turn overrides. None keeps legacy CLI/mobile behaviour.
/// A present empty set forbids every tool. Overrides never relax the host policy.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ComposerOptions {
    pub tool_names: Option<std::collections::BTreeSet<String>>,
    pub approval_mode: Option<ApprovalMode>,
    pub ask_every_tool: bool,
    pub reasoning_effort: Option<String>,
    pub omit_pinned: bool,
    pub pinned_budget: Option<usize>,
}

/// The desktop marks all lines of a citation, including multi-line pasted text.
pub fn is_reference_line(line: &str) -> bool {
    let s = line.trim_start();
    let marker = s
        .strip_prefix('【')
        .and_then(|v| v.split_once('】'))
        .or_else(|| s.split_once([':', '：']));
    s.starts_with('>')
        || marker.is_some_and(|(name, _)| {
            matches!(
                name.trim().to_ascii_lowercase().as_str(),
                "ナイン" | "nine" | "セプト" | "sept" | "antigravity" | "blossom" | "codex" | "dot"
            )
        })
}

/// Explicit, self-contained turn execution request eliminating global active-session coupling.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composer: Option<ComposerOptions>,
    pub session_id: String,
    pub turn_id: Option<String>,
    #[serde(default)]
    pub input_id: Option<String>,
    #[serde(default)]
    pub output_id: Option<String>,
    pub user_input: String,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub execution_mode: Option<ExecutionMode>,
    #[serde(default)]
    pub max_steps: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<FileAttachment>,
}

impl TurnRequest {
    pub fn new(session_id: impl Into<String>, user_input: impl Into<String>) -> Self {
        Self {
            composer: None,
            session_id: session_id.into(),
            turn_id: None,
            input_id: None,
            output_id: None,
            user_input: user_input.into(),
            client_id: None,
            workspace_id: None,
            execution_mode: None,
            max_steps: None,
            attachments: Vec::new(),
        }
    }
}

/// Metadata for a pending interactive approval request bound to an explicit session & turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingApprovalInfo {
    pub request_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub call_id: String,
    pub tool_name: String,
    pub arguments: String,
    pub risk: ToolRisk,
    #[serde(default)]
    pub side_effect: SideEffectClass,
    pub reason: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

/// Typed error category for structured logging, retry classification, and UI display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCategory {
    Transient,
    Persistence,
    Validation,
    Cancelled,
    Auth,
    Backend,
    Tool,
    NotFound,
    Conflict,
    Internal,
}

#[derive(Debug, Error)]
pub enum NineError {
    #[error("session not found: {0}")]
    SessionNotFound(String),
    #[error("session deleted during execution: {0}")]
    SessionDeleted(String),
    #[error("persistence failure ({operation}): {message}")]
    Persistence {
        operation: String,
        message: String,
        retryable: bool,
    },
    #[error("backend error ({category:?}): {message}")]
    Backend {
        category: ErrorCategory,
        message: String,
        retryable: bool,
    },
    #[error("turn cancelled: {0}")]
    Cancelled(String),
    #[error("validation error: {0}")]
    Validation(String),
    #[error("tool error ({tool}): {message}")]
    Tool { tool: String, message: String },
    #[error("internal error: {0}")]
    Internal(String),
}

impl NineError {
    pub fn category(&self) -> ErrorCategory {
        match self {
            Self::SessionNotFound(_) => ErrorCategory::NotFound,
            Self::SessionDeleted(_) => ErrorCategory::Conflict,
            Self::Persistence { .. } => ErrorCategory::Persistence,
            Self::Backend { category, .. } => *category,
            Self::Cancelled(_) => ErrorCategory::Cancelled,
            Self::Validation(_) => ErrorCategory::Validation,
            Self::Tool { .. } => ErrorCategory::Tool,
            Self::Internal(_) => ErrorCategory::Internal,
        }
    }

    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Persistence { retryable, .. } | Self::Backend { retryable, .. } => *retryable,
            _ => false,
        }
    }
}

/// Chat role following OpenAI Chat Completions schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

/// Tool call emitted by LLM.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: ToolCallFunction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallFunction {
    pub name: String,
    pub arguments: String,
}

/// Conversation message stored in session history & sent to OpenAI-compatible API.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    /// Local event metadata. Never serialized into inference wire messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<DateTime<Utc>>,
    pub role: Role,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional multimodal image data URLs (`data:image/...;base64,...`) for Vision backends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_urls: Option<Vec<String>>,
}

impl ChatMessage {
    pub fn system(text: impl Into<String>) -> Self {
        Self {
            timestamp: Some(Utc::now()),
            role: Role::System,
            content: Some(text.into()),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: None,
            name: None,
            image_urls: None,
        }
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self {
            timestamp: Some(Utc::now()),
            role: Role::User,
            content: Some(text.into()),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: None,
            name: None,
            image_urls: None,
        }
    }

    pub fn user_with_images(text: impl Into<String>, image_urls: Vec<String>) -> Self {
        Self {
            timestamp: Some(Utc::now()),
            role: Role::User,
            content: Some(text.into()),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: None,
            name: None,
            image_urls: if image_urls.is_empty() {
                None
            } else {
                Some(image_urls)
            },
        }
    }

    pub fn assistant(
        content: Option<String>,
        reasoning: Option<String>,
        tool_calls: Option<Vec<ToolCall>>,
    ) -> Self {
        Self {
            timestamp: Some(Utc::now()),
            role: Role::Assistant,
            content,
            reasoning_content: reasoning,
            tool_calls,
            tool_call_id: None,
            name: None,
            image_urls: None,
        }
    }

    pub fn tool(
        tool_call_id: impl Into<String>,
        name: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            timestamp: Some(Utc::now()),
            role: Role::Tool,
            content: Some(content.into()),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
            name: Some(name.into()),
            image_urls: None,
        }
    }
}

/// OpenAI JSON-Schema Tool definition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    #[serde(rename = "type")]
    pub kind: String,
    pub function: ToolFunctionDef,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolFunctionDef {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

/// Rich structured output from executing any tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolOutput {
    pub ok: bool,
    pub content: String,
    /// Optional unified diff for file edits (rendered highlighted in TUI & Web IDE).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    /// Optional saved screenshot / artifact path (rendered visually in Web IDE).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_path: Option<String>,
    /// Optional structured JSON metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

impl ToolOutput {
    pub fn ok(content: impl Into<String>) -> Self {
        Self {
            ok: true,
            content: content.into(),
            diff: None,
            artifact_path: None,
            metadata: None,
        }
    }

    pub fn err(content: impl Into<String>) -> Self {
        Self {
            ok: false,
            content: content.into(),
            diff: None,
            artifact_path: None,
            metadata: None,
        }
    }
}

/// Inference timing metrics from NINE-Core / llama.cpp.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TurnTimings {
    pub prompt_n: u64,
    pub predicted_n: u64,
    pub prompt_per_second: f64,
    pub predicted_per_second: f64,
    pub draft_n: u64,
    pub draft_n_accepted: u64,
    pub ttft_ms: f64,
    pub total_ms: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
    #[serde(default)]
    pub timings_present: bool,
}

/// Capabilities exposed by an inference backend (NINE-Core vs generic OpenAI-compatible).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendCapabilities {
    pub backend_name: String,
    pub supports_streaming: bool,
    pub supports_tool_calling: bool,
    pub supports_dflash: bool,
    pub supports_prefix_cache: bool,
    pub supports_profile_switching: bool,
    pub supports_telemetry: bool,
    #[serde(default)]
    pub supports_vision: bool,
    #[serde(default)]
    pub supports_embeddings: bool,
    #[serde(default)]
    pub supports_rerank: bool,
    #[serde(default)]
    pub supports_tokenize: bool,
    pub max_context_tokens: usize,
    pub max_concurrent_requests: usize,
}

impl Default for BackendCapabilities {
    fn default() -> Self {
        Self {
            backend_name: "openai-compatible".to_string(),
            supports_streaming: true,
            supports_tool_calling: true,
            supports_dflash: false,
            supports_prefix_cache: false,
            supports_profile_switching: false,
            supports_telemetry: false,
            supports_vision: false,
            supports_embeddings: false,
            supports_rerank: false,
            supports_tokenize: false,
            max_context_tokens: 32_768,
            max_concurrent_requests: 1,
        }
    }
}

/// Live NINE-Core backend status snapshot for TUI/Web sidebars and inference policies.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NineCoreTelemetry {
    pub connected: bool,
    pub state: String,
    pub profile: String,
    pub model_name: String,
    #[serde(default)]
    pub active_model_path: String,
    pub split_mode: String,
    #[serde(default)]
    pub ctx: u32,
    #[serde(default)]
    pub kv_global: String,
    #[serde(default)]
    pub kv_swa: String,
    pub use_dflash: bool,
    pub draft_n_max: u32,
    pub gpu0_vram_used_mib: f64,
    pub gpu0_vram_total_mib: f64,
    pub gpu0_util_pct: f64,
    pub gpu0_temp_c: f64,
    pub gpu1_vram_used_mib: f64,
    pub gpu1_vram_total_mib: f64,
    pub gpu1_util_pct: f64,
    pub gpu1_temp_c: f64,
    pub rolling_decode_tps: f64,
    #[serde(default)]
    pub rolling_prefill_tps: f64,
    #[serde(default)]
    pub rolling_ttft_ms: f64,
    pub rolling_draft_acceptance: Option<f64>,
    #[serde(default)]
    pub dflash_advice: String,
}

/// Budget breakdown reported by `ContextManager`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenBudgetReport {
    pub model_context_limit: usize,
    pub system_prompt_tokens: usize,
    pub tool_definitions_tokens: usize,
    pub pinned_memory_tokens: usize,
    pub project_instructions_tokens: usize,
    pub conversation_history_tokens: usize,
    pub retrieved_memory_tokens: usize,
    pub reserved_output_tokens: usize,
    pub total_used_tokens: usize,
    pub usage_ratio: f64,
    pub is_estimated: bool,
    pub recommended_action: String,
}

/// Real-time protocol events pushed from `nine-agent-core` to TUI, Web IDE, Mobile PWA, or Headless Exec.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    TurnStarted {
        #[serde(default)]
        session_id: String,
        turn_id: String,
        #[serde(default)]
        input_id: String,
        user_input: String,
    },
    TurnStateChanged {
        #[serde(default)]
        session_id: String,
        #[serde(default)]
        turn_id: String,
        state: TurnState,
        cancellable: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    ReasoningDelta {
        #[serde(default)]
        session_id: String,
        #[serde(default)]
        turn_id: String,
        delta: String,
    },
    ContentDelta {
        #[serde(default)]
        session_id: String,
        #[serde(default)]
        turn_id: String,
        delta: String,
    },
    ToolCallStarted {
        #[serde(default)]
        session_id: String,
        #[serde(default)]
        turn_id: String,
        call_id: String,
        name: String,
        arguments: String,
        risk: ToolRisk,
    },
    ApprovalRequired {
        #[serde(default)]
        session_id: String,
        #[serde(default)]
        turn_id: String,
        request_id: String,
        call_id: String,
        tool_name: String,
        arguments: String,
        risk: ToolRisk,
        #[serde(default)]
        side_effect: SideEffectClass,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at: Option<DateTime<Utc>>,
    },
    ApprovalResolved {
        #[serde(default)]
        session_id: String,
        request_id: String,
        decision: ApprovalDecision,
        #[serde(default)]
        reason: Option<String>,
    },
    ToolCallCompleted {
        #[serde(default)]
        session_id: String,
        #[serde(default)]
        turn_id: String,
        call_id: String,
        name: String,
        output: ToolOutput,
        duration_ms: u64,
    },
    TurnCompleted {
        #[serde(default)]
        session_id: String,
        turn_id: String,
        #[serde(default)]
        input_id: String,
        #[serde(default)]
        output_id: String,
        final_text: String,
        timings: TurnTimings,
        steps: usize,
        estimated_context_tokens: usize,
    },
    TurnIncomplete {
        #[serde(default)]
        session_id: String,
        turn_id: String,
        #[serde(default)]
        input_id: String,
        #[serde(default)]
        output_id: String,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        finish_reason: Option<String>,
        timings: TurnTimings,
        steps: usize,
        estimated_context_tokens: usize,
    },
    TurnCancelled {
        #[serde(default)]
        session_id: String,
        turn_id: String,
        #[serde(default)]
        input_id: String,
        #[serde(default)]
        output_id: String,
        reason: String,
    },
    PersistenceFailed {
        #[serde(default)]
        session_id: String,
        operation: String,
        message: String,
        retryable: bool,
    },
    SessionUpdated {
        session_id: String,
        action: String,
        #[serde(default)]
        title: String,
    },
    ResyncRequired {
        missed_from_seq: u64,
        latest_seq: u64,
        reason: String,
    },
    Info {
        #[serde(default)]
        session_id: String,
        message: String,
    },
    Error {
        #[serde(default)]
        session_id: String,
        message: String,
    },
    TelemetryUpdated {
        telemetry: NineCoreTelemetry,
    },
}

impl AgentEvent {
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::TurnStarted { session_id, .. }
            | Self::TurnStateChanged { session_id, .. }
            | Self::ReasoningDelta { session_id, .. }
            | Self::ContentDelta { session_id, .. }
            | Self::ToolCallStarted { session_id, .. }
            | Self::ApprovalRequired { session_id, .. }
            | Self::ApprovalResolved { session_id, .. }
            | Self::ToolCallCompleted { session_id, .. }
            | Self::TurnCompleted { session_id, .. }
            | Self::TurnIncomplete { session_id, .. }
            | Self::TurnCancelled { session_id, .. }
            | Self::PersistenceFailed { session_id, .. }
            | Self::SessionUpdated { session_id, .. }
            | Self::Info { session_id, .. }
            | Self::Error { session_id, .. } => {
                if session_id.is_empty() {
                    None
                } else {
                    Some(session_id.as_str())
                }
            }
            Self::ResyncRequired { .. } | Self::TelemetryUpdated { .. } => None,
        }
    }

    pub fn turn_id(&self) -> Option<&str> {
        match self {
            Self::TurnStarted { turn_id, .. }
            | Self::TurnStateChanged { turn_id, .. }
            | Self::ReasoningDelta { turn_id, .. }
            | Self::ContentDelta { turn_id, .. }
            | Self::ToolCallStarted { turn_id, .. }
            | Self::ApprovalRequired { turn_id, .. }
            | Self::ToolCallCompleted { turn_id, .. }
            | Self::TurnCompleted { turn_id, .. }
            | Self::TurnIncomplete { turn_id, .. }
            | Self::TurnCancelled { turn_id, .. } => {
                if turn_id.is_empty() {
                    None
                } else {
                    Some(turn_id.as_str())
                }
            }
            _ => None,
        }
    }

    /// Critical events MUST never be dropped silently and flush any buffered streaming deltas first.
    pub fn is_critical(&self) -> bool {
        !matches!(
            self,
            Self::ContentDelta { .. } | Self::ReasoningDelta { .. } | Self::TelemetryUpdated { .. }
        )
    }
}

/// Sequenced event envelope enabling gap detection, replay, deduplication, and WS resync.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub seq: u64,
    pub timestamp: DateTime<Utc>,
    pub critical: bool,
    #[serde(flatten)]
    pub event: AgentEvent,
}

impl EventEnvelope {
    pub fn wrap(seq: u64, event: AgentEvent) -> Self {
        Self {
            seq,
            timestamp: Utc::now(),
            critical: event.is_critical(),
            event,
        }
    }

    pub fn session_id(&self) -> Option<&str> {
        self.event.session_id()
    }

    pub fn turn_id(&self) -> Option<&str> {
        self.event.turn_id()
    }
}

/// Memory scope hierarchy (Phase 8).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    Global,
    User,
    #[default]
    Workspace,
    Project,
    Session,
    Temporary,
}

impl MemoryScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::User => "user",
            Self::Workspace => "workspace",
            Self::Project => "project",
            Self::Session => "session",
            Self::Temporary => "temporary",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "global" => Some(Self::Global),
            "user" => Some(Self::User),
            "workspace" => Some(Self::Workspace),
            "project" => Some(Self::Project),
            "session" => Some(Self::Session),
            "temporary" | "temp" => Some(Self::Temporary),
            _ => None,
        }
    }
}

/// Cognitive memory layer classification (Sept Knowledge & Skill Architecture v1.0).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryLayer {
    Working,
    Episodic,
    #[default]
    Semantic,
    Procedural,
    User,
    Project,
}

impl MemoryLayer {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Episodic => "episodic",
            Self::Semantic => "semantic",
            Self::Procedural => "procedural",
            Self::User => "user",
            Self::Project => "project",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "working" => Some(Self::Working),
            "episodic" => Some(Self::Episodic),
            "semantic" => Some(Self::Semantic),
            "procedural" => Some(Self::Procedural),
            "user" => Some(Self::User),
            "project" => Some(Self::Project),
            _ => None,
        }
    }
}

/// Lifecycle state for recorded task experiences.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExperienceStatus {
    #[default]
    Proposed,
    Unverified,
    Tested,
    Verified,
    Rejected,
    Deprecated,
}

impl ExperienceStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Proposed => "proposed",
            Self::Unverified => "unverified",
            Self::Tested => "tested",
            Self::Verified => "verified",
            Self::Rejected => "rejected",
            Self::Deprecated => "deprecated",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "proposed" => Some(Self::Proposed),
            "unverified" => Some(Self::Unverified),
            "tested" => Some(Self::Tested),
            "verified" => Some(Self::Verified),
            "rejected" => Some(Self::Rejected),
            "deprecated" => Some(Self::Deprecated),
            _ => None,
        }
    }
}

/// Lifecycle state for Dynamic Skill System packages.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillLifecycleState {
    #[default]
    Draft,
    SandboxTested,
    Validated,
    AwaitingApproval,
    Active,
    Revision,
    Deprecated,
}

impl SkillLifecycleState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::SandboxTested => "sandbox_tested",
            Self::Validated => "validated",
            Self::AwaitingApproval => "awaiting_approval",
            Self::Active => "active",
            Self::Revision => "revision",
            Self::Deprecated => "deprecated",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "draft" => Some(Self::Draft),
            "sandbox_tested" | "sandbox-tested" => Some(Self::SandboxTested),
            "validated" => Some(Self::Validated),
            "awaiting_approval" | "awaiting-approval" => Some(Self::AwaitingApproval),
            "active" => Some(Self::Active),
            "revision" => Some(Self::Revision),
            "deprecated" => Some(Self::Deprecated),
            _ => None,
        }
    }
}

/// Mandatory citation provenance returned by Hybrid RAG retrieval.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Citation {
    pub source_id: i64,
    pub document_id: i64,
    pub chunk_id: i64,
    pub source_path: String,
    pub location: String,
    pub relevance: f32,
    pub retrieval_method: String,
    pub excerpt: String,
    pub revision: i32,
    pub trust_status: String,
}

/// Persistent memory entry stored in SQLite + FTS5 (v0.2.0 metadata backward-compatible).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub id: i64,
    pub scope: String,
    #[serde(default = "default_layer")]
    pub layer: String,
    pub category: String,
    pub title: String,
    pub content: String,
    pub tags: Vec<String>,
    pub importance: i32,
    pub pinned: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub source: String,
    #[serde(default = "default_confidence")]
    pub confidence: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_accessed: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
}

fn default_layer() -> String {
    "semantic".to_string()
}

fn default_confidence() -> f32 {
    1.0
}

/// Summary metadata for a stored session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub workspace: String,
    pub message_count: usize,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub turn_state: TurnState,
    #[serde(default)]
    pub unsaved: bool,
    #[serde(default)]
    pub summary_version: u32,
}

/// Persisted record of a turn run for crash recovery (`Interrupted` restoration without re-running side effects).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnRunRecord {
    pub turn_id: String,
    #[serde(default)]
    pub input_id: String,
    #[serde(default)]
    pub output_id: String,
    pub session_id: String,
    pub state: TurnState,
    pub user_input: String,
    pub executed_side_effects: Vec<String>,
    pub error_message: Option<String>,
    pub started_at: String,
    pub updated_at: String,
}

/// File change checkpoint record for `/undo`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileCheckpoint {
    pub id: String,
    pub path: String,
    pub existed_before: bool,
    pub previous_content: Option<String>,
    pub timestamp: String,
    pub summary: String,
    #[serde(default)]
    pub session_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_envelope_serialization_preserves_event_type_and_seq() {
        let ev = AgentEvent::TurnStarted {
            session_id: "sess_1".into(),
            turn_id: "turn_1".into(),
            input_id: "input_1".into(),
            user_input: "hello".into(),
        };
        let env = EventEnvelope::wrap(42, ev);
        let raw = serde_json::to_string(&env).unwrap();
        assert!(raw.contains(r#""seq":42"#));
        assert!(raw.contains(r#""type":"turn_started""#));
        assert!(raw.contains(r#""critical":true"#));
        let back: EventEnvelope = serde_json::from_str(&raw).unwrap();
        assert_eq!(back.seq, 42);
        assert_eq!(back.session_id(), Some("sess_1"));
        assert!(back.critical);
    }

    #[test]
    fn test_critical_classification_and_mode_parsing() {
        assert!(AgentEvent::PersistenceFailed {
            session_id: "s".into(),
            operation: "save".into(),
            message: "locked".into(),
            retryable: true,
        }
        .is_critical());
        assert!(!AgentEvent::ContentDelta {
            session_id: "s".into(),
            turn_id: "t".into(),
            delta: "hi".into(),
        }
        .is_critical());
        assert_eq!(ExecutionMode::parse("coding"), Some(ExecutionMode::Coding));
        assert_eq!(
            ExecutionMode::parse("all-tools"),
            Some(ExecutionMode::AllTools)
        );
        assert_eq!(ToolCategory::parse("pcuse"), Some(ToolCategory::Desktop));
    }
}

#[cfg(test)]
mod sept_ui_tests {
    use super::*;
    #[test]
    fn sept_ui_legacy_chat_compatibility() {
        let m: ChatMessage = serde_json::from_str(r#"{"role":"user","content":"hello"}"#).unwrap();
        assert!(m.timestamp.is_none());
        assert!(ChatMessage::user("アズの依頼").timestamp.is_some());
        assert!(is_reference_line("【ナイン】実行決定"));
        assert!(is_reference_line("  Nine: go"));
        assert!(is_reference_line("> アズ：引用された言葉"));
        assert!(!is_reference_line("アズ：確認だけ"));
        assert!(!is_reference_line("無記名の依頼"));
    }
}
