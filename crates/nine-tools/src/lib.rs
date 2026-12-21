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

pub mod browser_tools;
pub mod fs_tools;
pub mod git_tools;
pub mod mcp_client;
pub mod memory_tools;
pub mod nine_core_tools;
pub mod pcuse_tools;
pub mod shell_tools;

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
        | "grep_search" => ToolCategory::Filesystem,
        "git_status" | "git_diff" | "git_log" => ToolCategory::Git,
        "run_command" => ToolCategory::Shell,
        "pc_screenshot" | "pc_list_windows" | "pc_focus_window" | "pc_mouse" | "pc_keyboard"
        | "pc_clipboard" | "pc_ui_tree" => ToolCategory::Desktop,
        "browser_launch" | "browser_navigate" | "browser_snapshot" | "browser_click"
        | "browser_type" | "browser_eval_js" | "browser_screenshot" | "browser_close" => {
            ToolCategory::Browser
        }
        "web_fetch" => ToolCategory::Research,
        "memory_store" | "memory_search" | "memory_list" | "memory_delete" => ToolCategory::Memory,
        "nine_core_status" | "nine_core_switch_profile" => ToolCategory::NineCore,
        "mcp_list_tools" | "mcp_call_tool" => ToolCategory::Mcp,
        _ => ToolCategory::Core,
    }
}

pub fn default_side_effect_for_tool(name: &str) -> SideEffectClass {
    match name {
        "write_file" | "edit_file" | "apply_patch" => SideEffectClass::WorkspaceFile,
        "memory_store" | "memory_delete" => SideEffectClass::MemoryWrite,
        "run_command" => SideEffectClass::ProcessExec,
        "pc_focus_window" | "pc_mouse" | "pc_keyboard" | "pc_clipboard" => {
            SideEffectClass::DesktopInput
        }
        "browser_launch" | "browser_navigate" | "browser_click" | "browser_type"
        | "browser_eval_js" | "browser_close" => SideEffectClass::BrowserState,
        "nine_core_switch_profile" => SideEffectClass::EngineConfig,
        "mcp_call_tool" => SideEffectClass::ExternalMcp,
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

                // Browser / Web cues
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
                        "ブラウザ",
                        "サイト",
                        "ページ",
                        "検索",
                        "調べて",
                        "リンク",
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
                if contains_any(&p, &["mcp", "blender", "solidcraft", "bambu"]) {
                    cats.insert(ToolCategory::Mcp);
                    matched_domain = true;
                }

                // Maker / CAD / 3D print cues
                if contains_any(
                    &p,
                    &[
                        "cad",
                        "stl",
                        "3mf",
                        "openscad",
                        "scad",
                        "kicad",
                        "pcb",
                        "3d",
                        "print",
                        "造形",
                        "プリント",
                        "基板",
                        "回路",
                        "モデル",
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
        assert_eq!(reg.names().len(), 38);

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

        // Coding prompt selects Filesystem + Shell + Core (much smaller than all 38!)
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
}
