//! Shared protocol types for NINE-Agent (inspired by `codex-rs/protocol` & OpenCode event bus).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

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

/// Decision returned by user/UI for a pending approval prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    ApproveOnce,
    ApproveAlwaysForTool,
    Deny,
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
}

impl ChatMessage {
    pub fn system(text: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: Some(text.into()),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: Some(text.into()),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }
    }

    pub fn assistant(
        content: Option<String>,
        reasoning: Option<String>,
        tool_calls: Option<Vec<ToolCall>>,
    ) -> Self {
        Self {
            role: Role::Assistant,
            content,
            reasoning_content: reasoning,
            tool_calls,
            tool_call_id: None,
            name: None,
        }
    }

    pub fn tool(
        tool_call_id: impl Into<String>,
        name: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            role: Role::Tool,
            content: Some(content.into()),
            reasoning_content: None,
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
            name: Some(name.into()),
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
}

/// Live NINE-Core backend status snapshot for TUI/Web sidebars.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NineCoreTelemetry {
    pub connected: bool,
    pub state: String,
    pub profile: String,
    pub model_name: String,
    pub split_mode: String,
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
    pub rolling_draft_acceptance: Option<f64>,
}

/// Real-time protocol events pushed from `nine-agent-core` to TUI, Web IDE, or Headless Exec.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    TurnStarted {
        #[serde(default)]
        session_id: String,
        turn_id: String,
        user_input: String,
    },
    ReasoningDelta {
        #[serde(default)]
        session_id: String,
        delta: String,
    },
    ContentDelta {
        #[serde(default)]
        session_id: String,
        delta: String,
    },
    ToolCallStarted {
        #[serde(default)]
        session_id: String,
        call_id: String,
        name: String,
        arguments: String,
        risk: ToolRisk,
    },
    ApprovalRequired {
        #[serde(default)]
        session_id: String,
        request_id: String,
        call_id: String,
        tool_name: String,
        arguments: String,
        risk: ToolRisk,
        reason: String,
    },
    ToolCallCompleted {
        #[serde(default)]
        session_id: String,
        call_id: String,
        name: String,
        output: ToolOutput,
        duration_ms: u64,
    },
    TurnCompleted {
        #[serde(default)]
        session_id: String,
        turn_id: String,
        final_text: String,
        timings: TurnTimings,
        steps: usize,
        estimated_context_tokens: usize,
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

/// Persistent memory entry stored in SQLite + FTS5.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub id: i64,
    pub scope: String,
    pub category: String,
    pub title: String,
    pub content: String,
    pub tags: Vec<String>,
    pub importance: i32,
    pub pinned: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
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
}
