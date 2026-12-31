//! Modular Coding Agent Tool Suite (v0.2.0):
//! - File ops & Codex-style `apply_patch` + durable SQLite-backed undo checkpoints
//! - Git inspection (with timeouts & cancellation)
//! - Shell execution (PowerShell with timeout, cancellation, `.kill_on_drop(true)`, safety guard)
//! - Native Windows PC-Use (Win32 GDI screenshot, windows, SendInput mouse/keyboard, safe clipboard, UI Automation)
//! - Pure-Rust CDP Browser Automation (isolated temp profile, race-free navigation) + `web_fetch`
//! - Persistent SQLite FTS5 Memory tools (scopes, dedup, superseding, TTL)
//! - NINE-Core engine telemetry & profile switching tools
//! - Generic JSON-RPC 2.0 stdio MCP client
//! - Dynamic Tool Registry (`ToolCategory`, `ExecutionMode`, schema cache, `tool_search`, `tool_enable_category`, `context_retrieve`)

pub mod analyzers;
pub mod blender_tools;
pub mod browser_tools;
pub mod creative_tools;
pub mod evaluation;
pub mod file_intel;
pub mod fs_tools;
pub mod git_tools;
pub mod mcp_client;
pub mod memory_tools;
pub mod modeling_router;
pub mod nine_core_tools;
pub mod pcuse_tools;
pub mod proc_tree;
pub mod rag_tools;
#[cfg(test)]
mod sept_tests;
pub mod sept_tools;
pub mod shell_tools;
pub mod skills;
pub mod web_search;

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use chrono::Utc;
use nine_core_client::LlmClient;
use nine_memory::AgentStore;
use nine_protocol::{
    ExecutionMode, FileCheckpoint, SideEffectClass, ToolCategory, ToolDefinition, ToolFunctionDef,
    ToolOutput, ToolRisk,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;
use tracing::warn;

/// Automatic file-checkpoint stack enabling `/undo` rollback after `write_file`, `edit_file`, or `apply_patch`.
/// Optionally backed by SQLite so undo history survives restarts, with poison-safe locking and
/// honest error reporting for unreadable/binary files (no false-positive "Restored" claims).
#[derive(Clone, Default)]
pub struct CheckpointStack {
    items: Arc<Mutex<Vec<FileCheckpoint>>>,
    store: Option<AgentStore>,
}

impl CheckpointStack {
    pub fn with_store(store: AgentStore) -> Self {
        let loaded = store.checkpoint_list(100).unwrap_or_default();
        Self {
            items: Arc::new(Mutex::new(loaded)),
            store: Some(store),
        }
    }

    pub fn record_before_edit(&self, path: &Path, summary: impl Into<String>) -> FileCheckpoint {
        let existed = path.exists();
        let prev = if existed {
            match std::fs::read_to_string(path) {
                Ok(s) => Some(s),
                Err(e) => {
                    warn!(path = %path.display(), error = %e, "checkpoint could not read pre-existing UTF-8 content");
                    None
                }
            }
        } else {
            None
        };
        let cp = FileCheckpoint {
            id: uuid::Uuid::new_v4().simple().to_string()[..8].to_string(),
            path: path.to_string_lossy().to_string(),
            existed_before: existed,
            previous_content: prev,
            timestamp: Utc::now().format("%H:%M:%S").to_string(),
            summary: summary.into(),
            session_id: None,
        };
        if let Ok(mut guard) = self.items.lock() {
            guard.push(cp.clone());
        } else {
            warn!("checkpoint mutex poisoned during record_before_edit");
        }
        if let Some(store) = &self.store {
            if let Err(e) = store.checkpoint_save(&cp) {
                warn!(checkpoint_id = %cp.id, error = %e, "failed to persist checkpoint to sqlite");
            }
        }
        cp
    }

    pub fn undo_last(&self) -> Result<Option<String>> {
        let maybe = {
            let mut guard = self
                .items
                .lock()
                .map_err(|_| anyhow!("checkpoint mutex poisoned"))?;
            guard.pop()
        };
        let Some(cp) = maybe else {
            return Ok(None);
        };
        let p = PathBuf::from(&cp.path);
        if cp.existed_before {
            let Some(prev) = cp.previous_content else {
                return Err(anyhow!(
                    "Cannot restore {} (checkpoint {}): original file was unreadable or binary when captured",
                    cp.path,
                    cp.id
                ));
            };
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&p, prev)?;
            if let Some(store) = &self.store {
                let _ = store.checkpoint_delete(&cp.id);
            }
            Ok(Some(format!("Restored {} (checkpoint {})", cp.path, cp.id)))
        } else {
            if p.exists() {
                std::fs::remove_file(&p)?;
            }
            if let Some(store) = &self.store {
                let _ = store.checkpoint_delete(&cp.id);
            }
            Ok(Some(format!(
                "Removed newly created {} (checkpoint {})",
                cp.path, cp.id
            )))
        }
    }

    pub fn list(&self) -> Vec<FileCheckpoint> {
        self.items.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

/// Shared execution context passed into every tool invocation.
#[derive(Clone)]
pub struct ToolContext {
    pub workspace: PathBuf,
    pub artifacts_dir: PathBuf,
    pub memory_scope: String,
    pub store: AgentStore,
    pub checkpoints: CheckpointStack,
    pub llm_client: LlmClient,
    pub browser: browser_tools::BrowserManager,
    pub mcp: mcp_client::McpManager,
}

impl ToolContext {
    /// Resolves a relative or absolute path safely, preventing accidental writes outside workspace when `require_within_workspace` is true.
    pub fn resolve_path(&self, raw: &str, require_within_workspace: bool) -> Result<PathBuf> {
        let p = PathBuf::from(raw);
        let joined = if p.is_absolute() {
            p
        } else {
            self.workspace.join(p)
        };
        let norm = normalize_lexical(&joined);
        if require_within_workspace {
            let ws_norm = normalize_lexical(&self.workspace);
            let norm_lc = norm
                .to_string_lossy()
                .replace('/', "\\")
                .to_ascii_lowercase();
            let ws_lc = ws_norm
                .to_string_lossy()
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_ascii_lowercase();
            let within = norm_lc == ws_lc
                || norm_lc
                    .strip_prefix(&ws_lc)
                    .map(|rest| rest.starts_with('\\'))
                    .unwrap_or(false);
            if !within {
                return Err(anyhow!(
                    "Path '{}' resolves outside workspace '{}'; write blocked for safety",
                    norm.display(),
                    ws_norm.display()
                ));
            }
        }
        Ok(norm)
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn default_category_for_tool(name: &str) -> ToolCategory {
    match name {
        "tool_search" | "tool_enable_category" | "context_retrieve" => ToolCategory::Core,
        "read_file" | "write_file" | "edit_file" | "apply_patch" | "list_dir" | "find_files"
        | "grep_search" | "analyze_file" => ToolCategory::Filesystem,
        "git_status" | "git_diff" | "git_log" => ToolCategory::Git,
        "run_command" => ToolCategory::Shell,
        "pc_screenshot" | "pc_list_windows" | "pc_focus_window" | "pc_mouse" | "pc_keyboard"
        | "pc_clipboard" | "pc_ui_tree" => ToolCategory::Desktop,
        "browser_launch" | "browser_navigate" | "browser_snapshot" | "browser_click"
        | "browser_type" | "browser_eval_js" | "browser_screenshot" | "browser_close" => {
            ToolCategory::Browser
        }
        "web_fetch"
        | "web_search"
        | "web_image_search"
        | "search_status"
        | "rag_ingest_local"
        | "rag_ingest_web"
        | "rag_research"
        | "rag_search"
        | "rag_manage"
        | "learn_file"
        | "hf_space_inspect"
        | "hf_local_feasibility" => ToolCategory::Research,
        "memory_store" | "memory_search" | "memory_list" | "memory_delete" => ToolCategory::Memory,
        "nine_core_status" | "nine_core_switch_profile" => ToolCategory::NineCore,
        "mcp_list_tools" | "mcp_call_tool" | "mcp_status" | "mcp_discover" | "mcp_health_check" => {
            ToolCategory::Mcp
        }
        "blender_info"
        | "blender_execute"
        | "blender_validate_geometry"
        | "blender_repair_geometry"
        | "blender_render"
        | "blender_export"
        | "blender_scene_reset"
        | "unity_detect_env"
        | "unity_batch_run"
        | "vcc_list_projects"
        | "vrc_avatar_audit"
        | "vrc_world_scaffold"
        | "vrc_upload_guard"
        | "vision_eval_image"
        | "pipeline_validate_asset"
        | "mech_validate_joints"
        | "osc_send_state"
        | "osc_listen_once"
        | "modeling_backend_status"
        | "modeling_route_task"
        | "modeling_compile_semantic" => ToolCategory::Maker,
        _ => ToolCategory::Core,
    }
}

pub fn default_side_effect_for_tool(name: &str) -> SideEffectClass {
    match name {
        "write_file"
        | "edit_file"
        | "apply_patch"
        | "blender_repair_geometry"
        | "blender_export"
        | "blender_scene_reset"
        | "modeling_compile_semantic"
        | "vrc_world_scaffold" => SideEffectClass::WorkspaceFile,
        "memory_store" | "memory_delete" | "rag_ingest_local" | "rag_ingest_web"
        | "rag_research" | "rag_manage" | "learn_file" => SideEffectClass::MemoryWrite,
        "run_command" | "blender_execute" | "blender_render" | "unity_batch_run" => {
            SideEffectClass::ProcessExec
        }
        "pc_focus_window" | "pc_mouse" | "pc_keyboard" | "pc_clipboard" => {
            SideEffectClass::DesktopInput
        }
        "browser_launch" | "browser_navigate" | "browser_click" | "browser_type"
        | "browser_eval_js" | "browser_close" => SideEffectClass::BrowserState,
        "nine_core_switch_profile" => SideEffectClass::EngineConfig,
        "mcp_call_tool" | "osc_send_state" => SideEffectClass::ExternalMcp,
        _ => SideEffectClass::None,
    }
}

#[async_trait]
pub trait AgentTool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn risk(&self) -> ToolRisk;
    fn category(&self) -> ToolCategory {
        default_category_for_tool(self.name())
    }
    fn side_effect(&self) -> SideEffectClass {
        default_side_effect_for_tool(self.name())
    }
    fn cancellable(&self) -> bool {
        false
    }
    fn parameters_schema(&self) -> Value;
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput>;
    async fn execute_cancellable(
        &self,
        args: Value,
        ctx: &ToolContext,
        _cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        self.execute(args, ctx).await
    }

    fn to_definition(&self) -> ToolDefinition {
        ToolDefinition {
            kind: "function".to_string(),
            function: ToolFunctionDef {
                name: self.name().to_string(),
                description: self.description().to_string(),
                parameters: self.parameters_schema(),
            },
        }
    }
}

// ---------- Core Meta-Tools (Dynamic Tool Expansion & Archived Context Retrieval) ----------

pub struct ToolSearchTool;
#[async_trait]
impl AgentTool for ToolSearchTool {
    fn name(&self) -> &str {
        "tool_search"
    }
    fn description(&self) -> &str {
        "Search available NINE-Agent tool categories and tool names by keyword when a needed capability is not yet loaded."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Core
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Keyword (e.g. 'browser', 'screenshot', 'git', 'file', 'mcp', 'gpu')" }
            },
            "required": ["query"]
        })
    }
    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput> {
        let q = args
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let reg = ToolRegistry::with_default_tools();
        let mut hits = Vec::new();
        for tool in reg.tools.values() {
            let name = tool.name();
            let desc = tool.description();
            let cat = tool.category().as_str();
            if q.is_empty()
                || name.to_ascii_lowercase().contains(&q)
                || desc.to_ascii_lowercase().contains(&q)
                || cat.contains(&q)
            {
                hits.push(format!("- [{cat}] `{name}`: {desc}"));
            }
        }
        if hits.is_empty() {
            Ok(ToolOutput::ok(format!(
                "No tools matched '{q}'. Available categories: core, filesystem, git, shell, memory, browser, research, desktop, nine_core, mcp, maker."
            )))
        } else {
            Ok(ToolOutput::ok(format!(
                "Matching tools ({}):\n{}\nUse `tool_enable_category` to activate a category for subsequent steps.",
                hits.len(),
                hits.join("\n")
            )))
        }
    }
}

pub struct ToolEnableCategoryTool;
#[async_trait]
impl AgentTool for ToolEnableCategoryTool {
    fn name(&self) -> &str {
        "tool_enable_category"
    }
    fn description(&self) -> &str {
        "Enable an additional tool category (filesystem, git, shell, memory, browser, research, desktop, nine_core, mcp, maker) for the current session."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Core
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "category": {
                    "type": "string",
                    "enum": ["filesystem", "git", "shell", "memory", "browser", "research", "desktop", "nine_core", "mcp", "maker"]
                }
            },
            "required": ["category"]
        })
    }
    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput> {
        let raw = args
            .get("category")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'category'"))?;
        let Some(cat) = ToolCategory::parse(raw) else {
            return Ok(ToolOutput::err(format!("Unknown tool category '{raw}'")));
        };
        let mut out = ToolOutput::ok(format!(
            "Enabled tool category `{}` for subsequent steps in this turn/session.",
            cat.as_str()
        ));
        out.metadata = Some(json!({ "enable_category": cat.as_str() }));
        Ok(out)
    }
}

pub struct ContextRetrieveTool;
#[async_trait]
impl AgentTool for ContextRetrieveTool {
    fn name(&self) -> &str {
        "context_retrieve"
    }
    fn description(&self) -> &str {
        "Retrieve the verbatim original text of an archived conversation message or compacted tool output by `archive_id`."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Core
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "archive_id": { "type": "string", "description": "Archive ID referenced in structured summary or compacted tool output" }
            },
            "required": ["archive_id"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let aid = args
            .get("archive_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'archive_id'"))?;
        match ctx.store.get_archived_message(aid)? {
            Some(entry) => {
                let body = entry
                    .message
                    .content
                    .unwrap_or_else(|| "(empty content)".into());
                let clipped: String = body.chars().take(16_000).collect();
                Ok(ToolOutput::ok(format!(
                    "[Archived {} | role={:?} | session={}]\n{}",
                    entry.archive_id, entry.message.role, entry.session_id, clipped
                )))
            }
            None => Ok(ToolOutput::err(format!("Archive ID '{aid}' not found."))),
        }
    }
}

type SchemaCache = Arc<Mutex<HashMap<Vec<ToolCategory>, Arc<Vec<ToolDefinition>>>>>;

/// Dynamic Tool Registry with deterministic `BTreeMap` ordering and cached schema sets.
#[derive(Clone, Default)]
pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn AgentTool>>,
    schema_cache: SchemaCache,
}

impl ToolRegistry {
    pub fn with_default_tools() -> Self {
        let mut reg = Self::default();
        // Core meta-tools (dynamic expansion & archived context retrieval)
        reg.register(Arc::new(ToolSearchTool));
        reg.register(Arc::new(ToolEnableCategoryTool));
        reg.register(Arc::new(ContextRetrieveTool));
        // File & Patch tools
        reg.register(Arc::new(fs_tools::ReadFileTool));
        reg.register(Arc::new(fs_tools::WriteFileTool));
        reg.register(Arc::new(fs_tools::EditFileTool));
        reg.register(Arc::new(fs_tools::ApplyPatchTool));
        reg.register(Arc::new(fs_tools::ListDirTool));
        reg.register(Arc::new(fs_tools::FindFilesTool));
        reg.register(Arc::new(fs_tools::GrepSearchTool));
        reg.register(Arc::new(file_intel::AnalyzeFileTool));
        // Git tools
        reg.register(Arc::new(git_tools::GitStatusTool));
        reg.register(Arc::new(git_tools::GitDiffTool));
        reg.register(Arc::new(git_tools::GitLogTool));
        // Shell tool
        reg.register(Arc::new(shell_tools::RunCommandTool));
        // PC-Use tools (Windows native)
        reg.register(Arc::new(pcuse_tools::PcScreenshotTool));
        reg.register(Arc::new(pcuse_tools::PcListWindowsTool));
        reg.register(Arc::new(pcuse_tools::PcFocusWindowTool));
        reg.register(Arc::new(pcuse_tools::PcMouseTool));
        reg.register(Arc::new(pcuse_tools::PcKeyboardTool));
        reg.register(Arc::new(pcuse_tools::PcClipboardTool));
        reg.register(Arc::new(pcuse_tools::PcUiTreeTool));
        // Browser & Web tools (Pure Rust CDP + HTTP fetch)
        reg.register(Arc::new(browser_tools::BrowserLaunchTool));
        reg.register(Arc::new(browser_tools::BrowserNavigateTool));
        reg.register(Arc::new(browser_tools::BrowserSnapshotTool));
        reg.register(Arc::new(browser_tools::BrowserClickTool));
        reg.register(Arc::new(browser_tools::BrowserTypeTool));
        reg.register(Arc::new(browser_tools::BrowserEvalJsTool));
        reg.register(Arc::new(browser_tools::BrowserScreenshotTool));
        reg.register(Arc::new(browser_tools::BrowserCloseTool));
        reg.register(Arc::new(browser_tools::WebFetchTool));
        // Web Research & SQLite Hybrid RAG tools
        reg.register(Arc::new(rag_tools::WebSearchTool));
        reg.register(Arc::new(rag_tools::WebImageSearchTool));
        reg.register(Arc::new(rag_tools::SearchStatusTool));
        reg.register(Arc::new(rag_tools::RagIngestLocalTool));
        reg.register(Arc::new(rag_tools::RagIngestWebTool));
        reg.register(Arc::new(rag_tools::RagResearchTool));
        reg.register(Arc::new(rag_tools::RagSearchTool));
        reg.register(Arc::new(rag_tools::RagManageTool));
        reg.register(Arc::new(file_intel::LearnFileTool));
        // Memory tools
        reg.register(Arc::new(memory_tools::MemoryStoreTool));
        reg.register(Arc::new(memory_tools::MemorySearchTool));
        reg.register(Arc::new(memory_tools::MemoryListTool));
        reg.register(Arc::new(memory_tools::MemoryDeleteTool));
        // NINE-Core engine tools
        reg.register(Arc::new(nine_core_tools::NineCoreStatusTool));
        reg.register(Arc::new(nine_core_tools::NineCoreSwitchProfileTool));
        // MCP bridge tools
        reg.register(Arc::new(mcp_client::McpListToolsTool));
        reg.register(Arc::new(mcp_client::McpCallTool));
        reg.register(Arc::new(mcp_client::McpStatusTool));
        reg.register(Arc::new(mcp_client::McpDiscoverTool));
        reg.register(Arc::new(mcp_client::McpHealthCheckTool));
        // Native Headless Blender 3D Scene / Maker tools
        reg.register(Arc::new(blender_tools::BlenderInfoTool));
        reg.register(Arc::new(blender_tools::BlenderExecuteTool));
        reg.register(Arc::new(blender_tools::BlenderValidateGeometryTool));
        reg.register(Arc::new(blender_tools::BlenderRepairGeometryTool));
        reg.register(Arc::new(blender_tools::BlenderRenderTool));
        reg.register(Arc::new(blender_tools::BlenderExportTool));
        reg.register(Arc::new(blender_tools::BlenderSceneResetTool));
        // Project SEPT Creative Engineering Toolchain (Unity / VRChat / HF / Vision / Pipeline / OSC -> 101 total)
        reg.register(Arc::new(creative_tools::UnityDetectEnvTool));
        reg.register(Arc::new(creative_tools::UnityBatchRunTool));
        reg.register(Arc::new(creative_tools::VccListProjectsTool));
        reg.register(Arc::new(creative_tools::VrcAvatarAuditTool));
        reg.register(Arc::new(creative_tools::VrcWorldScaffoldTool));
        reg.register(Arc::new(creative_tools::VrcUploadGuardTool));
        reg.register(Arc::new(creative_tools::HfSpaceInspectTool));
        reg.register(Arc::new(creative_tools::HfLocalFeasibilityTool));
        reg.register(Arc::new(creative_tools::VisionEvalImageTool));
        reg.register(Arc::new(creative_tools::PipelineValidateAssetTool));
        reg.register(Arc::new(creative_tools::MechValidateJointsTool));
        reg.register(Arc::new(creative_tools::OscSendStateTool));
        reg.register(Arc::new(creative_tools::OscListenOnceTool));
        // Sept Knowledge & Skill Architecture v1.0 tools (30 additions) + Web Search v0.4 (2 additions -> 85 total)
        reg.register(Arc::new(sept_tools::AttachmentListTool));
        reg.register(Arc::new(sept_tools::AttachmentInspectTool));
        reg.register(Arc::new(sept_tools::AttachmentPreviewTool));
        reg.register(Arc::new(sept_tools::AttachmentExtractTool));
        reg.register(Arc::new(sept_tools::KnowledgeIngestTool));
        reg.register(Arc::new(sept_tools::KnowledgeSearchTool));
        reg.register(Arc::new(sept_tools::KnowledgeFetchTool));
        reg.register(Arc::new(sept_tools::KnowledgeUpdateTool));
        reg.register(Arc::new(sept_tools::KnowledgeReindexTool));
        reg.register(Arc::new(sept_tools::KnowledgeCollectionsTool));
        reg.register(Arc::new(sept_tools::KnowledgeStatsTool));
        reg.register(Arc::new(sept_tools::MemoryUpdateTool));
        reg.register(Arc::new(sept_tools::MemoryForgetTool));
        reg.register(Arc::new(sept_tools::MemoryConflictsTool));
        reg.register(Arc::new(sept_tools::SkillSearchTool));
        reg.register(Arc::new(sept_tools::SkillInspectTool));
        reg.register(Arc::new(sept_tools::SkillLoadTool));
        reg.register(Arc::new(sept_tools::SkillCreateTool));
        reg.register(Arc::new(sept_tools::SkillValidateTool));
        reg.register(Arc::new(sept_tools::SkillTestTool));
        reg.register(Arc::new(sept_tools::SkillUpdateTool));
        reg.register(Arc::new(sept_tools::SkillRollbackTool));
        reg.register(Arc::new(sept_tools::ExperienceSearchTool));
        reg.register(Arc::new(sept_tools::ExperienceRecordTool));
        reg.register(Arc::new(sept_tools::ExperienceVerifyTool));
        reg.register(Arc::new(sept_tools::ExperienceCompareTool));
        reg.register(Arc::new(evaluation::ArtifactInspectTool));
        reg.register(Arc::new(evaluation::ArtifactValidateTool));
        reg.register(Arc::new(evaluation::ArtifactCompareTool));
        reg.register(Arc::new(evaluation::RenderCompareTool));
        reg.register(Arc::new(modeling_router::ModelingBackendStatusTool));
        reg.register(Arc::new(modeling_router::ModelingRouteTaskTool));
        reg.register(Arc::new(modeling_router::ModelingCompileSemanticTool));
        reg
    }

    pub fn register(&mut self, tool: Arc<dyn AgentTool>) {
        self.tools.insert(tool.name().to_string(), tool);
        if let Ok(mut cache) = self.schema_cache.lock() {
            cache.clear();
        }
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn AgentTool>> {
        self.tools.get(name).cloned()
    }

    /// Returns all registered tool definitions in stable sorted order (legacy AllTools behavior).
    pub fn definitions(&self) -> Vec<ToolDefinition> {
        self.tools.values().map(|t| t.to_definition()).collect()
    }

    /// Returns cached, stably ordered tool definitions for the selected categories.
    pub fn definitions_for_categories(
        &self,
        categories: &BTreeSet<ToolCategory>,
    ) -> Arc<Vec<ToolDefinition>> {
        if categories.is_empty() {
            return Arc::new(Vec::new());
        }
        let key: Vec<ToolCategory> = categories.iter().copied().collect();
        if let Ok(cache) = self.schema_cache.lock() {
            if let Some(hit) = cache.get(&key) {
                return hit.clone();
            }
        }
        let defs: Vec<ToolDefinition> = self
            .tools
            .values()
            .filter(|t| categories.contains(&t.category()))
            .map(|t| t.to_definition())
            .collect();
        let arc = Arc::new(defs);
        if let Ok(mut cache) = self.schema_cache.lock() {
            cache.insert(key, arc.clone());
        }
        arc
    }

    /// Deterministic, zero-LLM-cost tool category selector for Phase 6.
    pub fn select_categories(
        mode: ExecutionMode,
        prompt: &str,
        extra_enabled: &BTreeSet<ToolCategory>,
    ) -> BTreeSet<ToolCategory> {
        let mut cats = BTreeSet::new();
        match mode {
            ExecutionMode::Chat => {
                // Pure chat mode: zero tool schemas for minimal TTFT
                return cats;
            }
            ExecutionMode::AllTools => {
                for c in [
                    ToolCategory::Core,
                    ToolCategory::Memory,
                    ToolCategory::Filesystem,
                    ToolCategory::Git,
                    ToolCategory::Shell,
                    ToolCategory::Browser,
                    ToolCategory::Desktop,
                    ToolCategory::Research,
                    ToolCategory::Mcp,
                    ToolCategory::NineCore,
                    ToolCategory::Maker,
                ] {
                    cats.insert(c);
                }
                return cats;
            }
            ExecutionMode::Coding => {
                cats.extend([
                    ToolCategory::Core,
                    ToolCategory::Filesystem,
                    ToolCategory::Git,
                    ToolCategory::Shell,
                    ToolCategory::Memory,
                ]);
            }
            ExecutionMode::Research => {
                cats.extend([
                    ToolCategory::Core,
                    ToolCategory::Browser,
                    ToolCategory::Research,
                    ToolCategory::Memory,
                ]);
            }
            ExecutionMode::Desktop => {
                cats.extend([
                    ToolCategory::Core,
                    ToolCategory::Desktop,
                    ToolCategory::Memory,
                ]);
            }
            ExecutionMode::Maker => {
                cats.extend([
                    ToolCategory::Core,
                    ToolCategory::Filesystem,
                    ToolCategory::Shell,
                    ToolCategory::Memory,
                    ToolCategory::Maker,
                ]);
            }
            ExecutionMode::Maintenance => {
                cats.extend([
                    ToolCategory::Core,
                    ToolCategory::NineCore,
                    ToolCategory::Shell,
                    ToolCategory::Memory,
                ]);
            }
            ExecutionMode::Auto => {
                let p = prompt.to_lowercase();
                let mut matched_domain = false;

                // Coding / Filesystem cues
                if contains_any(
                    &p,
                    &[
                        "file",
                        "read",
                        "write",
                        "edit",
                        "patch",
                        "src",
                        "code",
                        "rust",
                        "cargo",
                        "python",
                        "js",
                        "ts",
                        "html",
                        "css",
                        "json",
                        "toml",
                        "grep",
                        "search",
                        "dir",
                        "folder",
                        "refactor",
                        "fix",
                        "bug",
                        "test",
                        "build",
                        "compile",
                        "ファイル",
                        "コード",
                        "編集",
                        "修正",
                        "作成",
                        "実装",
                        "構成",
                        "一覧",
                        "検索",
                        "テスト",
                        "ビルド",
                        "リファクタ",
                        "バグ",
                    ],
                ) {
                    cats.insert(ToolCategory::Filesystem);
                    matched_domain = true;
                }

                // Git cues
                if contains_any(
                    &p,
                    &[
                        "git",
                        "diff",
                        "commit",
                        "branch",
                        "status",
                        "log",
                        "差分",
                        "コミット",
                        "履歴",
                        "変更点",
                    ],
                ) {
                    cats.insert(ToolCategory::Git);
                    matched_domain = true;
                }

                // Shell / command cues
                if contains_any(
                    &p,
                    &[
                        "run",
                        "exec",
                        "command",
                        "shell",
                        "powershell",
                        "pytest",
                        "cargo",
                        "npm",
                        "build",
                        "test",
                        "bench",
                        "実行",
                        "コマンド",
                        "テスト",
                        "ビルド",
                    ],
                ) {
                    cats.insert(ToolCategory::Shell);
                    matched_domain = true;
                }

                // Browser / Web / RAG / Research cues
                if contains_any(
                    &p,
                    &[
                        "http://",
                        "https://",
                        "browser",
                        "chrome",
                        "edge",
                        "cdp",
                        "url",
                        "web",
                        "site",
                        "page",
                        "scrape",
                        "fetch",
                        "rag",
                        "knowledge",
                        "research",
                        "ingest",
                        "index",
                        "docs",
                        "doc",
                        "wiki",
                        "huggingface",
                        "hf",
                        "spaces",
                        "space",
                        "ブラウザ",
                        "サイト",
                        "ページ",
                        "検索",
                        "調べて",
                        "調査",
                        "リサーチ",
                        "リンク",
                        "ネット",
                        "蓄積",
                        "ナレッジ",
                        "知識",
                        "収集",
                        "取り込",
                        "文献",
                        "資料",
                    ],
                ) {
                    cats.insert(ToolCategory::Browser);
                    cats.insert(ToolCategory::Research);
                    matched_domain = true;
                }

                // Desktop / PC-Use cues
                if contains_any(
                    &p,
                    &[
                        "screen",
                        "screenshot",
                        "window",
                        "mouse",
                        "click",
                        "keyboard",
                        "clipboard",
                        "desktop",
                        "pc_screenshot",
                        "pc_list_windows",
                        "pc_ui_tree",
                        "ui tree",
                        "画面",
                        "スクショ",
                        "スクリーンショット",
                        "ウィンドウ",
                        "マウス",
                        "クリック",
                        "キーボード",
                        "クリップボード",
                        "デスクトップ",
                        "pc状況",
                    ],
                ) {
                    cats.insert(ToolCategory::Desktop);
                    matched_domain = true;
                }

                // Memory cues
                if contains_any(
                    &p,
                    &[
                        "memory",
                        "remember",
                        "recall",
                        "pinned",
                        "記憶",
                        "覚え",
                        "メモリ",
                        "保存して",
                        "思い出",
                    ],
                ) {
                    cats.insert(ToolCategory::Memory);
                    matched_domain = true;
                }

                // NINE-Core / GPU engine cues
                if contains_any(
                    &p,
                    &[
                        "nine_core",
                        "nine-core",
                        "gpu",
                        "vram",
                        "dflash",
                        "profile",
                        "tps",
                        "推論",
                        "エンジン",
                        "プロファイル",
                        "温度",
                    ],
                ) {
                    cats.insert(ToolCategory::NineCore);
                    matched_domain = true;
                }

                // MCP cues
                if contains_any(
                    &p,
                    &[
                        "mcp",
                        "blender",
                        "solidcraft",
                        "bambu",
                        "huggingface",
                        "hf",
                        "unity",
                        "vrchat",
                        "vrc",
                        "osc",
                    ],
                ) {
                    cats.insert(ToolCategory::Mcp);
                    matched_domain = true;
                }

                // Maker / CAD / 3D / Blender / Unity / VRChat / Mechanism cues
                if contains_any(
                    &p,
                    &[
                        "blender",
                        "bpy",
                        "glb",
                        "gltf",
                        "fbx",
                        "vrm",
                        "ply",
                        "obj",
                        "mesh",
                        "render",
                        "cycles",
                        "eevee",
                        "animation",
                        "unity",
                        "vrchat",
                        "vrc",
                        "vcc",
                        "vpm",
                        "udon",
                        "avatar",
                        "physbone",
                        "ndmf",
                        "modular",
                        "osc",
                        "chatbox",
                        "rig",
                        "joint",
                        "vision",
                        "cad",
                        "stl",
                        "3mf",
                        "openscad",
                        "scad",
                        "kicad",
                        "pcb",
                        "3d",
                        "print",
                        "ブレンダー",
                        "ユニティ",
                        "アバター",
                        "ワールド",
                        "レンダリング",
                        "メッシュ",
                        "シーン",
                        "アニメーション",
                        "造形",
                        "プリント",
                        "基板",
                        "回路",
                        "モデル",
                        "機構",
                        "関節",
                        "可動",
                        "シルエット",
                        "視覚",
                    ],
                ) {
                    cats.insert(ToolCategory::Maker);
                    cats.insert(ToolCategory::Filesystem);
                    cats.insert(ToolCategory::Shell);
                    matched_domain = true;
                }

                // Always keep tiny Core meta-tools when any domain or multi-clause task prompt is used
                if matched_domain || prompt.chars().count() > 28 {
                    cats.insert(ToolCategory::Core);
                }
            }
        }
        cats.extend(extra_enabled.iter().copied());
        cats
    }

    pub fn names(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nine_core_client::ClientConfig;
    use serde_json::json;

    fn make_test_ctx() -> (PathBuf, ToolContext) {
        let root =
            std::env::temp_dir().join(format!("nine_agent_test_{}", uuid::Uuid::new_v4().simple()));
        let artifacts = root.join(".nine-agent").join("artifacts");
        std::fs::create_dir_all(&artifacts).unwrap();
        let store = AgentStore::open(root.join(".nine-agent").join("memory.db")).unwrap();
        let checkpoints = CheckpointStack::with_store(store.clone());
        let ctx = ToolContext {
            workspace: root.clone(),
            artifacts_dir: artifacts,
            memory_scope: "test_ws".into(),
            store,
            checkpoints,
            llm_client: LlmClient::new(ClientConfig::default()).unwrap(),
            browser: browser_tools::BrowserManager::default(),
            mcp: mcp_client::McpManager::default(),
        };
        (root, ctx)
    }

    #[tokio::test]
    async fn test_fs_patch_undo_and_workspace_boundary() {
        let (root, ctx) = make_test_ctx();
        let reg = ToolRegistry::with_default_tools();
        assert_eq!(reg.names().len(), 104);

        let out = reg
            .get("write_file")
            .unwrap()
            .execute(
                json!({"path": "hello.txt", "content": "line1\nline2\nline3\n"}),
                &ctx,
            )
            .await
            .unwrap();
        assert!(out.ok, "write_file failed: {}", out.content);

        let out = reg
            .get("read_file")
            .unwrap()
            .execute(json!({"path": "hello.txt"}), &ctx)
            .await
            .unwrap();
        assert!(out.ok && out.content.contains("line2"));

        let out = reg
            .get("edit_file")
            .unwrap()
            .execute(
                json!({"path": "hello.txt", "target": "line2", "replacement": "line2_edited"}),
                &ctx,
            )
            .await
            .unwrap();
        assert!(out.ok && out.diff.is_some());

        let patch = "*** Begin Patch\n\
*** Update File: hello.txt\n\
@@\n\
 line1\n\
-line2_edited\n\
+line2_patched\n\
 line3\n\
*** Add File: sub/added.rs\n\
+pub fn answer() -> u32 { 42 }\n\
*** End Patch\n";
        let out = reg
            .get("apply_patch")
            .unwrap()
            .execute(json!({"patch": patch}), &ctx)
            .await
            .unwrap();
        assert!(out.ok, "apply_patch failed: {}", out.content);
        assert!(std::fs::read_to_string(root.join("hello.txt"))
            .unwrap()
            .contains("line2_patched"));
        assert!(std::fs::read_to_string(root.join("sub/added.rs"))
            .unwrap()
            .contains("42"));

        let found = reg
            .get("find_files")
            .unwrap()
            .execute(json!({"pattern": "*.rs"}), &ctx)
            .await
            .unwrap();
        assert!(found.ok && found.content.contains("added.rs"));

        let grep = reg
            .get("grep_search")
            .unwrap()
            .execute(json!({"query": "line2_patched"}), &ctx)
            .await
            .unwrap();
        assert!(grep.ok && grep.content.contains("hello.txt"));

        // Durable checkpoints persisted to SQLite & undo rolls back cleanly
        assert!(!ctx.store.checkpoint_list(20).unwrap().is_empty());
        let undo1 = ctx.checkpoints.undo_last().unwrap();
        assert!(undo1.is_some());
        assert!(!root.join("sub/added.rs").exists());
        let undo2 = ctx.checkpoints.undo_last().unwrap();
        assert!(undo2.is_some());
        assert!(std::fs::read_to_string(root.join("hello.txt"))
            .unwrap()
            .contains("line2_edited"));

        // Workspace boundary safety check
        assert!(ctx.resolve_path("../escape.txt", true).is_err());
        let sibling_prefix = format!("{}_sibling\\evil.txt", root.display());
        assert!(ctx.resolve_path(&sibling_prefix, true).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn test_shell_tool_denylist_and_cancellation() {
        let (root, ctx) = make_test_ctx();
        let reg = ToolRegistry::with_default_tools();

        let blocked = reg
            .get("run_command")
            .unwrap()
            .execute(json!({"command": "format c: /q"}), &ctx)
            .await
            .unwrap();
        assert!(!blocked.ok && blocked.content.contains("Blocked"));

        let ok = reg
            .get("run_command")
            .unwrap()
            .execute(json!({"command": "Write-Output 'nine-agent-ok'"}), &ctx)
            .await
            .unwrap();
        assert!(ok.ok && ok.content.contains("nine-agent-ok"));

        // Cancellation aborts long-running shell command promptly
        let cancel = CancellationToken::new();
        let c2 = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            c2.cancel();
        });
        let t0 = std::time::Instant::now();
        let aborted = reg
            .get("run_command")
            .unwrap()
            .execute_cancellable(json!({"command": "Start-Sleep -Seconds 15"}), &ctx, cancel)
            .await
            .unwrap();
        assert!(!aborted.ok && aborted.content.contains("cancelled"));
        assert!(t0.elapsed().as_secs() < 5);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn test_dynamic_tool_selection_and_schema_cache() {
        let reg = ToolRegistry::with_default_tools();
        let empty = BTreeSet::new();

        // Simple Japanese greeting in Auto mode selects 0 tools (massive TTFT savings!)
        let greet_cats = ToolRegistry::select_categories(
            ExecutionMode::Auto,
            "こんにちは。元気ですか？",
            &empty,
        );
        assert!(greet_cats.is_empty());
        assert_eq!(reg.definitions_for_categories(&greet_cats).len(), 0);

        // Coding prompt selects Filesystem + Shell + Core (much smaller than all 53!)
        let code_cats = ToolRegistry::select_categories(
            ExecutionMode::Auto,
            "Cargo.toml を読んで cargo test を実行して",
            &empty,
        );
        let code_defs = reg.definitions_for_categories(&code_cats);
        assert!(code_defs.iter().any(|d| d.function.name == "read_file"));
        assert!(code_defs.iter().any(|d| d.function.name == "run_command"));
        assert!(code_defs.len() < reg.definitions().len() / 2);

        // Second call hits schema cache (same Arc pointer)
        let code_defs2 = reg.definitions_for_categories(&code_cats);
        assert!(Arc::ptr_eq(&code_defs, &code_defs2));

        // Legacy AllTools retains every single tool
        let all_cats = ToolRegistry::select_categories(ExecutionMode::AllTools, "hi", &empty);
        assert_eq!(
            reg.definitions_for_categories(&all_cats).len(),
            reg.definitions().len()
        );
    }

    #[tokio::test]
    async fn test_memory_tools_roundtrip() {
        let (root, ctx) = make_test_ctx();
        let reg = ToolRegistry::with_default_tools();

        let stored = reg
            .get("memory_store")
            .unwrap()
            .execute(
                json!({
                    "title": "GPU構成",
                    "content": "RTX 4070 Ti SUPER 16GB + RTX 3060 12GB",
                    "category": "fact",
                    "pinned": true
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(stored.ok);

        let searched = reg
            .get("memory_search")
            .unwrap()
            .execute(json!({"query": "4070"}), &ctx)
            .await
            .unwrap();
        assert!(searched.ok && searched.content.contains("RTX 4070 Ti SUPER"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn test_windows_pcuse_list_windows_and_screenshot() {
        let (root, ctx) = make_test_ctx();
        let reg = ToolRegistry::with_default_tools();

        let wins = reg
            .get("pc_list_windows")
            .unwrap()
            .execute(json!({}), &ctx)
            .await
            .unwrap();
        assert!(wins.ok, "pc_list_windows failed: {}", wins.content);

        let shot = reg
            .get("pc_screenshot")
            .unwrap()
            .execute(json!({"filename": "test_screen.png"}), &ctx)
            .await
            .unwrap();
        if shot.ok {
            let png_path = PathBuf::from(
                shot.artifact_path
                    .expect("missing pc_screenshot artifact_path"),
            );
            assert!(png_path.exists());
            let bytes = std::fs::read(&png_path).unwrap();
            assert!(bytes.len() > 100 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n");
        } else {
            assert!(
                shot.content.contains("Win32 BitBlt failed"),
                "unexpected pc_screenshot error: {}",
                shot.content
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn test_pure_rust_cdp_browser_lifecycle() {
        if browser_tools::find_chromium_binary().is_none() {
            return;
        }
        let (root, ctx) = make_test_ctx();
        let reg = ToolRegistry::with_default_tools();

        let launch = reg
            .get("browser_launch")
            .unwrap()
            .execute(json!({"headless": true}), &ctx)
            .await
            .unwrap();
        assert!(launch.ok, "browser_launch failed: {}", launch.content);

        let nav = reg
            .get("browser_navigate")
            .unwrap()
            .execute(json!({"url": "data:text/html,<title>NINE-Agent CDP</title><body><h1 id='h'>Hello Rust CDP</h1><button id='b' onclick=\"document.getElementById('h').textContent='Clicked!'\">Go</button></body>"}), &ctx)
            .await
            .unwrap();
        assert!(
            nav.ok && nav.content.contains("NINE-Agent CDP"),
            "nav={}",
            nav.content
        );

        let snap = reg
            .get("browser_snapshot")
            .unwrap()
            .execute(json!({}), &ctx)
            .await
            .unwrap();
        assert!(
            snap.ok && snap.content.contains("Hello Rust CDP"),
            "snap={}",
            snap.content
        );

        let click = reg
            .get("browser_click")
            .unwrap()
            .execute(json!({"selector": "#b"}), &ctx)
            .await
            .unwrap();
        assert!(click.ok, "click={}", click.content);

        let js = reg
            .get("browser_eval_js")
            .unwrap()
            .execute(
                json!({"expression": "document.getElementById('h').textContent"}),
                &ctx,
            )
            .await
            .unwrap();
        assert!(
            js.ok && js.content.contains("Clicked!"),
            "js={}",
            js.content
        );

        let shot = reg
            .get("browser_screenshot")
            .unwrap()
            .execute(json!({"filename": "cdp_test.png"}), &ctx)
            .await
            .unwrap();
        assert!(shot.ok, "browser_screenshot failed: {}", shot.content);
        let cdp_png = shot
            .artifact_path
            .expect("missing browser_screenshot artifact_path");
        let bytes = std::fs::read(&cdp_png).unwrap();
        assert!(bytes.len() > 100 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n");

        let close = reg
            .get("browser_close")
            .unwrap()
            .execute(json!({}), &ctx)
            .await
            .unwrap();
        assert!(close.ok);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn test_blender_3d_scene_qa_repair_render_export_lifecycle() {
        assert_eq!(blender_tools::sanitize_scene_name(None), "default");
        assert_eq!(
            blender_tools::sanitize_scene_name(Some("../bad scene/1")),
            "___bad_scene_1"
        );

        let reg = ToolRegistry::with_default_tools();
        let cats = ToolRegistry::select_categories(
            ExecutionMode::Auto,
            "Blender で 3D シーンを作ってレンダリングして",
            &BTreeSet::new(),
        );
        assert!(cats.contains(&ToolCategory::Maker));
        let defs = reg.definitions_for_categories(&cats);
        assert!(defs.iter().any(|d| d.function.name == "blender_execute"));
        assert!(defs.iter().any(|d| d.function.name == "blender_render"));
        assert!(defs
            .iter()
            .any(|d| d.function.name == "blender_validate_geometry"));

        // Run real headless Blender E2E test whenever Blender is installed on this host
        if blender_tools::find_blender_binary().is_none() {
            return;
        }

        let (root, ctx) = make_test_ctx();

        // 1. Create a cube with unapplied non-uniform scale in a fresh scene
        let exec_out = reg
            .get("blender_execute")
            .unwrap()
            .execute(
                json!({
                    "scene": "unit_test",
                    "reset": true,
                    "clear_default": true,
                    "code": "import bpy\nbpy.ops.mesh.primitive_cube_add(size=1.0, location=(0, 0, 0.5))\nobj = bpy.context.active_object\nobj.name = 'TestBox'\nobj.scale = (1.5, 1.0, 2.0)\nprint('CREATED_TESTBOX')\n"
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(exec_out.ok, "blender_execute failed: {}", exec_out.content);
        assert!(exec_out.content.contains("CREATED_TESTBOX"));
        assert!(exec_out.content.contains("TestBox"));

        // 2. Validate geometry -> detects unapplied_scale
        let qa_before = reg
            .get("blender_validate_geometry")
            .unwrap()
            .execute(json!({ "scene": "unit_test", "target": "TestBox" }), &ctx)
            .await
            .unwrap();
        assert!(
            qa_before.ok,
            "validate before failed: {}",
            qa_before.content
        );
        assert!(
            qa_before.content.contains("\"unapplied_scale\": true")
                && qa_before.content.contains("\"is_manifold\": true"),
            "qa_before={}",
            qa_before.content
        );

        // 3. Repair geometry -> applies scale & confirms clean
        let repair_out = reg
            .get("blender_repair_geometry")
            .unwrap()
            .execute(
                json!({
                    "scene": "unit_test",
                    "target": "TestBox",
                    "operations": ["apply_scale", "merge_doubles", "recalc_normals_outside"]
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(repair_out.ok, "repair failed: {}", repair_out.content);

        let qa_after = reg
            .get("blender_validate_geometry")
            .unwrap()
            .execute(json!({ "scene": "unit_test", "target": "TestBox" }), &ctx)
            .await
            .unwrap();
        assert!(qa_after.ok);
        assert!(
            qa_after.content.contains("\"all_clean\": true")
                && qa_after.content.contains("\"unapplied_scale\": false"),
            "qa_after={}",
            qa_after.content
        );

        // 4. Export GLB & STL and verify real binary magic / non-empty output
        let glb_out = reg
            .get("blender_export")
            .unwrap()
            .execute(
                json!({
                    "scene": "unit_test",
                    "format": "glb",
                    "output_path": "exports/test_box.glb"
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(glb_out.ok, "glb export failed: {}", glb_out.content);
        let glb_bytes = std::fs::read(root.join("exports/test_box.glb")).unwrap();
        assert!(glb_bytes.len() > 64 && &glb_bytes[0..4] == b"glTF");

        let stl_out = reg
            .get("blender_export")
            .unwrap()
            .execute(
                json!({
                    "scene": "unit_test",
                    "format": "stl",
                    "output_path": "exports/test_box.stl"
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(stl_out.ok, "stl export failed: {}", stl_out.content);
        assert!(
            std::fs::metadata(root.join("exports/test_box.stl"))
                .unwrap()
                .len()
                > 84
        );

        // 5. Render quick orbit PNG preview with CYCLES_CPU (8 samples, 256x192)
        let ren_out = reg
            .get("blender_render")
            .unwrap()
            .execute(
                json!({
                    "scene": "unit_test",
                    "engine": "CYCLES_CPU",
                    "camera_mode": "orbit",
                    "samples": 4,
                    "width": 256,
                    "height": 192,
                    "filename": "test_box_preview.png"
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(ren_out.ok, "render failed: {}", ren_out.content);
        let png_path = ren_out.artifact_path.expect("missing render artifact_path");
        let png_bytes = std::fs::read(&png_path).unwrap();
        assert!(png_bytes.len() > 100 && &png_bytes[0..8] == b"\x89PNG\r\n\x1a\n");

        // 6. Undo scene backup works
        let undo_out = reg
            .get("blender_scene_reset")
            .unwrap()
            .execute(json!({ "scene": "unit_test", "action": "undo" }), &ctx)
            .await
            .unwrap();
        assert!(undo_out.ok, "undo failed: {}", undo_out.content);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn test_rag_local_web_crawl_research_and_hybrid_retrieval() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let reg = ToolRegistry::with_default_tools();
        let cats = ToolRegistry::select_categories(
            ExecutionMode::Auto,
            "ネットとローカルを調査してRAGに蓄積検索して",
            &BTreeSet::new(),
        );
        assert!(cats.contains(&ToolCategory::Research));
        let defs = reg.definitions_for_categories(&cats);
        for expected in [
            "web_search",
            "rag_ingest_local",
            "rag_ingest_web",
            "rag_research",
            "rag_search",
            "rag_manage",
        ] {
            assert!(
                defs.iter().any(|d| d.function.name == expected),
                "missing {expected} in Research category"
            );
        }

        // Verify DuckDuckGo HTML parser & uddg redirect unwrapping
        let sample_ddg = r#"
          <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fdocs.rs%2Faxum%2Flatest%2F&amp;rut=1">Axum Docs</a>
          <a class="result__snippet">Ergonomic web framework for Rust &amp; Tokio.</a>
        "#;
        let parsed = rag_tools::parse_ddg_html_results(sample_ddg, 5);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].url, "https://docs.rs/axum/latest/");
        assert!(parsed[0].snippet.contains("Rust & Tokio"));

        let (root, ctx) = make_test_ctx();
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(
            root.join("docs/kv_cache.md"),
            "# Hybrid KV Cache\n\nGlobal層はQ4_1、Sliding WindowのLocal層はFP16で保持することで長文推論VRAMを大幅削減できる。\n",
        )
        .unwrap();
        std::fs::write(root.join("docs/binary.bin"), [0u8, 1, 2, 3, 0, 255]).unwrap();

        // 1. Ingest local directory into RAG
        let loc_out = reg
            .get("rag_ingest_local")
            .unwrap()
            .execute(
                json!({
                    "path": "docs",
                    "collection": "engine-notes",
                    "tags": ["kv", "vram"]
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(loc_out.ok, "rag_ingest_local failed: {}", loc_out.content);
        assert!(loc_out.content.contains("\"created\": 1"));

        // 2. Spin up local mock HTTP server with two linked pages and test rag_ingest_web + follow_links
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            for _ in 0..4 {
                if let Ok((mut sock, _)) = listener.accept().await {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let body = if req.contains("GET /page2 ") {
                        "<html><head><title>Page 2 Spec</title></head><body><h2>DFlash-2 Speculative</h2><p>DFlash-2 draft head runs on GPU1 RTX 3060.</p></body></html>"
                    } else {
                        "<html><head><title>Index Doc</title></head><body><h1>NINE-Core Architecture</h1><p>Asymmetric Tensor Split 65:35 across RTX 4070 Ti SUPER and RTX 3060.</p><a href=\"/page2\">Next</a></body></html>"
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
            }
        });

        let web_out = reg
            .get("rag_ingest_web")
            .unwrap()
            .execute(
                json!({
                    "url": format!("http://{addr}/"),
                    "collection": "engine-notes",
                    "follow_links": true,
                    "max_pages": 3
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(web_out.ok, "rag_ingest_web failed: {}", web_out.content);
        assert!(
            web_out.content.contains("\"created\": 2"),
            "expected 2 crawled pages: {}",
            web_out.content
        );
        srv.abort();

        // 3. Hybrid Japanese & English RAG retrieval across both local and web sources
        let ja_res = reg
            .get("rag_search")
            .unwrap()
            .execute(
                json!({
                    "query": "Sliding WindowのLocal層 VRAM削減",
                    "collection": "engine-notes"
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(ja_res.ok && ja_res.content.contains("docs/kv_cache.md"));

        let web_res = reg
            .get("rag_search")
            .unwrap()
            .execute(
                json!({
                    "query": "DFlash-2 draft head RTX 3060",
                    "source_type": "web"
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(web_res.ok && web_res.content.contains("Page 2 Spec"));

        // 4. rag_research (local mode) + rag_manage note/stats/delete
        let res_tool = reg
            .get("rag_research")
            .unwrap()
            .execute(
                json!({
                    "topic": "Hybrid KV Cache VRAM",
                    "collection": "research-run",
                    "sources": "local",
                    "local_paths": ["docs"]
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(res_tool.ok && res_tool.content.contains("\"retrieved_count\": 1"));

        let note_out = reg
            .get("rag_manage")
            .unwrap()
            .execute(
                json!({
                    "action": "add_note",
                    "collection": "engine-notes",
                    "title": "調査まとめ",
                    "content": "Hybrid KV CacheとDFlash-2の併用で高速化可能。"
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(note_out.ok && note_out.content.contains("\"status\": \"created\""));

        let stats_out = reg
            .get("rag_manage")
            .unwrap()
            .execute(json!({ "action": "stats" }), &ctx)
            .await
            .unwrap();
        assert!(stats_out.ok && stats_out.content.contains("\"document_count\": 4"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn test_file_intel_analyze_learn_and_upload_safety() {
        let (root, ctx) = make_test_ctx();
        let reg = ToolRegistry::with_default_tools();
        assert_eq!(reg.definitions().len(), 104);

        // 1. Filename sanitization blocks traversal
        assert_eq!(
            file_intel::sanitize_filename("../../evil/secret.txt"),
            "secret.txt"
        );

        // 2. Code / CSV / JSON / Image / Binary STL / GGUF analysis
        let py = file_intel::analyze_file_bytes(
            "demo.py",
            b"class Core:\n    pass\n\ndef infer():\n    return 1\n",
            None,
        );
        assert_eq!(py.kind, "code");
        assert!(py.outline.iter().any(|s| s.contains("class Core")));

        let csv_r = file_intel::analyze_file_bytes(
            "scores.csv",
            b"name,tps,ok\nGlimmer,68.5,true\nQwen,95.2,true\n",
            None,
        );
        assert_eq!(csv_r.kind, "table");
        assert_eq!(csv_r.stats["table"]["rows"], 2);
        assert_eq!(csv_r.stats["table"]["schema"][1]["type"], "float");

        let mut png = vec![0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&32u32.to_be_bytes());
        png.extend_from_slice(&24u32.to_be_bytes());
        png.extend_from_slice(&[8, 2, 0, 0, 0]);
        let img = file_intel::analyze_file_bytes("pic.png", &png, Some("image/png"));
        assert_eq!(img.kind, "image");
        assert_eq!(img.stats["width"], 32);
        assert_eq!(img.stats["height"], 24);
        assert!(img
            .image_data_url
            .as_deref()
            .unwrap_or("")
            .starts_with("data:image/png;base64,"));

        // 3. FlateDecode PDF extraction & scanned-PDF detection
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut enc, b"BT /F1 12 Tf (Hello Rust PDF) Tj ET").unwrap();
        let comp = enc.finish().unwrap();
        let mut pdf = format!(
            "%PDF-1.4\n1 0 obj << /Type /Page >> endobj\n2 0 obj << /Length {} /Filter /FlateDecode >>\nstream\n",
            comp.len()
        )
        .into_bytes();
        pdf.extend_from_slice(&comp);
        pdf.extend_from_slice(b"\nendstream\nendobj\n%%EOF\n");
        let pdf_rep = file_intel::analyze_file_bytes("spec.pdf", &pdf, None);
        assert_eq!(pdf_rep.extraction_status, "ok");
        assert!(pdf_rep.text_extracted.contains("Hello Rust PDF"));

        let scanned = file_intel::analyze_file_bytes(
            "scan.pdf",
            b"%PDF-1.4\n1 0 obj << /Type /Page >> endobj\n%%EOF",
            None,
        );
        assert_eq!(scanned.extraction_status, "scanned_or_encoded");

        // 4. Upload save + analyze_file + learn_file (RAG + pinned memory) + delete
        let stored = file_intel::save_upload_bytes(
            &root,
            "../../guide.md",
            "## 設計メモ\n非対称テンソル分割は 65:35 を基準とします。".as_bytes(),
        )
        .unwrap();
        assert!(stored.ends_with("_guide.md"));

        let ana_out = reg
            .get("analyze_file")
            .unwrap()
            .execute(json!({ "upload_name": stored }), &ctx)
            .await
            .unwrap();
        assert!(ana_out.ok && ana_out.content.contains("guide.md"));

        let lrn_out = reg
            .get("learn_file")
            .unwrap()
            .execute(
                json!({
                    "upload_name": stored,
                    "collection": "uploads-col",
                    "pin_memory": true
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(lrn_out.ok && lrn_out.content.contains("\"status\": \"created\""));
        assert!(!ctx
            .store
            .rag_search("非対称テンソル", Some("uploads-col"), None, 5)
            .unwrap()
            .is_empty());
        assert!(ctx.store.memory_count().unwrap() >= 1);
        assert!(file_intel::delete_upload(&root, &stored).unwrap());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    #[ignore = "hits live public web endpoints; run explicitly with --ignored --nocapture"]
    async fn live_e2e_web_search_and_rag_verification() {
        let (root, ctx) = make_test_ctx();
        let reg = ToolRegistry::with_default_tools();

        // 1. Direct DuckDuckGo HTML probe (intermittently challenges HTTP 202 vs serves HTTP 200)
        let ddg_out = reg
            .get("web_search")
            .unwrap()
            .execute(
                json!({
                    "query": "rust programming language",
                    "providers": ["duckduckgo_html"],
                    "max_results": 3
                }),
                &ctx,
            )
            .await
            .unwrap();
        println!("=== [1] DDG DIRECT === ok={}", ddg_out.ok);
        println!("{}", ddg_out.content);
        let ddg_val: Value = serde_json::from_str(&ddg_out.content).unwrap();
        let ddg_failed = !ddg_out.ok;
        if ddg_failed {
            assert_eq!(
                ddg_val.get("all_failed").and_then(|v| v.as_bool()),
                Some(true)
            );
            assert!(ddg_val["results"].as_array().unwrap().is_empty());
        } else {
            assert_eq!(
                ddg_val.get("all_failed").and_then(|v| v.as_bool()),
                Some(false)
            );
            assert!(!ddg_val["results"].as_array().unwrap().is_empty());
        }

        // 2. Japanese general queries (real past failure cases!) -> fallback through wikipedia
        for q in ["アカギツネ", "ガンダムEz8"] {
            let out = reg
                .get("web_search")
                .unwrap()
                .execute(json!({ "query": q, "max_results": 4 }), &ctx)
                .await
                .unwrap();
            println!("=== [2] JP GENERAL ({q}) === ok={}", out.ok);
            let v: Value = serde_json::from_str(&out.content).unwrap();
            println!(
                "primary={} fallback={} latency={}ms results={}",
                v["primary_provider"],
                v["fallback_used"],
                v["total_latency_ms"],
                v["results"].as_array().map(|a| a.len()).unwrap_or(0)
            );
            assert!(out.ok, "JP query '{q}' failed: {}", out.content);
            assert!(!v["results"].as_array().unwrap().is_empty());
        }

        // 3. Direct checks for keyless JSON APIs + self-hosted SearXNG
        let cases: &[(&str, &str, &str)] = &[
            ("searxng", "ガンダムEz8", "general"),
            ("github", "llama.cpp", "code"),
            ("qiita", "rust tokio", "tech"),
            ("zenn", "rust", "tech"),
            ("hacker_news", "llama.cpp", "tech"),
            ("stackoverflow", "rust tokio async", "code"),
            ("mdn", "fetch api", "code"),
            ("huggingface", "gemma", "tech"),
        ];
        for &(prov, q, kind) in cases {
            let out = reg
                .get("web_search")
                .unwrap()
                .execute(
                    json!({
                        "query": q,
                        "kind": kind,
                        "providers": [prov],
                        "max_results": 3
                    }),
                    &ctx,
                )
                .await
                .unwrap();
            let v: Value = serde_json::from_str(&out.content).unwrap();
            println!(
                "=== [3:{prov}] ({q}) === ok={} latency={}ms count={} top={}",
                out.ok,
                v["total_latency_ms"],
                v["results"].as_array().map(|a| a.len()).unwrap_or(0),
                v["results"][0]["url"]
            );
            assert!(
                out.ok,
                "provider '{prov}' failed for '{q}': {}",
                out.content
            );
        }

        // 4. Academic merged multi-provider query -> arXiv + OpenAlex
        let ac_out = reg
            .get("web_search")
            .unwrap()
            .execute(
                json!({
                    "query": "speculative decoding",
                    "kind": "academic",
                    "merge_providers": true,
                    "max_results": 6
                }),
                &ctx,
            )
            .await
            .unwrap();
        let ac_v: Value = serde_json::from_str(&ac_out.content).unwrap();
        println!(
            "=== [4] ACADEMIC MERGE === ok={} providers={} latency={}ms count={}",
            ac_out.ok,
            ac_v["providers_used"],
            ac_v["total_latency_ms"],
            ac_v["results"].as_array().map(|a| a.len()).unwrap_or(0)
        );
        assert!(ac_out.ok);

        // 5. Image reference search + validated raster download to temp artifacts/research_refs/
        let img_out = reg
            .get("web_image_search")
            .unwrap()
            .execute(
                json!({ "query": "red fox vulpes vulpes", "max_results": 4, "download": true }),
                &ctx,
            )
            .await
            .unwrap();
        let img_v: Value = serde_json::from_str(&img_out.content).unwrap();
        println!(
            "=== [5] IMAGE SEARCH === ok={} ref_status={} providers={} fallback={} saved={} dl_err={}",
            img_out.ok,
            img_v["reference_status"],
            img_v["search"]["providers_used"],
            img_v["search"]["fallback_used"],
            img_v["saved_reference_images"],
            img_v["download_errors"]
        );
        if !img_out.ok {
            println!("IMG_FAIL_BODY={}", img_out.content);
        }
        assert!(img_out.ok);
        let saved_imgs = img_v["saved_reference_images"].as_array().unwrap();
        assert!(
            !saved_imgs.is_empty(),
            "expected at least 1 downloaded raster image"
        );
        for p_str in saved_imgs {
            let p = Path::new(p_str.as_str().unwrap());
            let meta = std::fs::metadata(p).unwrap();
            assert!(
                meta.len() > 1000,
                "downloaded image unexpectedly tiny: {}",
                p.display()
            );
        }

        // 6. WebFetch untrusted reference wrapping
        let fetch_out = reg
            .get("web_fetch")
            .unwrap()
            .execute(
                json!({ "url": "https://en.wikipedia.org/wiki/Red_fox", "max_chars": 2500 }),
                &ctx,
            )
            .await
            .unwrap();
        println!(
            "=== [6] WEB FETCH === ok={} len={} has_untrusted={} closes={}",
            fetch_out.ok,
            fetch_out.content.len(),
            fetch_out.content.contains("<untrusted_reference"),
            fetch_out.content.matches("</untrusted_reference>").count()
        );
        assert!(fetch_out.ok, "web_fetch failed: {}", fetch_out.content);
        assert!(fetch_out.content.contains("<untrusted_reference"));
        assert_eq!(
            fetch_out.content.matches("</untrusted_reference>").count(),
            1
        );

        // 7. Deep RAG Research + Dedup on repeat + provenance tags
        let r1 = reg
            .get("rag_research")
            .unwrap()
            .execute(
                json!({
                    "topic": "speculative decoding",
                    "collection": "e2e-research",
                    "sources": "web",
                    "kind": "academic",
                    "deep": true,
                    "max_web_pages": 3
                }),
                &ctx,
            )
            .await
            .unwrap();
        let r1_v: Value = serde_json::from_str(&r1.content).unwrap();
        println!(
            "=== [7a] DEEP RAG RESEARCH === ok={} provider={} queries={} retrieved={} gaps={} conflicts={}",
            r1.ok,
            r1_v["web_search_provider"],
            r1_v["queries_executed"],
            r1_v["retrieved_count"],
            r1_v["gaps"],
            r1_v["conflicts"]
        );
        println!("web_ingest={}", r1_v["web_ingest"]);
        println!("followup_ingest={}", r1_v["followup_ingest"]);
        assert!(r1.ok);

        // Repeat same URLs -> should report unchanged/deduplicated (0 newly created if same URLs!)
        let docs_before = ctx.store.rag_stats().unwrap().document_count;
        let _r2 = reg
            .get("rag_research")
            .unwrap()
            .execute(
                json!({
                    "topic": "speculative decoding",
                    "collection": "e2e-research",
                    "sources": "web",
                    "kind": "academic",
                    "deep": false,
                    "max_web_pages": 2
                }),
                &ctx,
            )
            .await
            .unwrap();
        let docs_after = ctx.store.rag_stats().unwrap().document_count;
        println!("=== [7b] RAG DEDUP === docs_before={docs_before} docs_after={docs_after}");

        // 8. Live search_status snapshot (verify circuit state consistency)
        let st_out = reg
            .get("search_status")
            .unwrap()
            .execute(json!({}), &ctx)
            .await
            .unwrap();
        println!("=== [8] SEARCH STATUS === {}", st_out.content);
        assert!(st_out.ok);
        let st_v: Value = serde_json::from_str(&st_out.content).unwrap();
        let ddg_st = st_v["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "duckduckgo_html")
            .unwrap();
        let expected_ddg_circuit = if ddg_failed { "open" } else { "closed" };
        assert_eq!(ddg_st["circuit_state"], expected_ddg_circuit);

        let _ = std::fs::remove_dir_all(&root);
    }
}
