//! Modular Coding Agent Tool Suite:
//! - File ops & Codex-style `apply_patch` + automatic undo checkpoints
//! - Git inspection
//! - Shell execution (PowerShell/cmd with timeout & safety guard)
//! - Native Windows PC-Use (Win32 GDI screenshot, windows, SendInput mouse/keyboard, clipboard, UI Automation)
//! - Pure-Rust CDP Browser Automation (Chrome/Edge isolated session, DOM snapshot, click, type, eval, screenshot) + `web_fetch`
//! - Persistent SQLite FTS5 Memory tools
//! - NINE-Core engine telemetry & profile switching tools
//! - Generic JSON-RPC 2.0 stdio MCP client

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
use nine_protocol::{FileCheckpoint, ToolDefinition, ToolFunctionDef, ToolOutput, ToolRisk};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Automatic file-checkpoint stack enabling `/undo` rollback after `write_file`, `edit_file`, or `apply_patch`.
#[derive(Clone, Default)]
pub struct CheckpointStack {
    items: Arc<Mutex<Vec<FileCheckpoint>>>,
}

impl CheckpointStack {
    pub fn record_before_edit(&self, path: &Path, summary: impl Into<String>) -> FileCheckpoint {
        let existed = path.exists();
        let prev = if existed {
            std::fs::read_to_string(path).ok()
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
        };
        self.items.lock().unwrap().push(cp.clone());
        cp
    }

    pub fn undo_last(&self) -> Result<Option<String>> {
        let maybe = self.items.lock().unwrap().pop();
        let Some(cp) = maybe else {
            return Ok(None);
        };
        let p = PathBuf::from(&cp.path);
        if cp.existed_before {
            if let Some(prev) = cp.previous_content {
                if let Some(parent) = p.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&p, prev)?;
            }
            Ok(Some(format!("Restored {} (checkpoint {})", cp.path, cp.id)))
        } else {
            if p.exists() {
                std::fs::remove_file(&p)?;
            }
            Ok(Some(format!(
                "Removed newly created {} (checkpoint {})",
                cp.path, cp.id
            )))
        }
    }

    pub fn list(&self) -> Vec<FileCheckpoint> {
        self.items.lock().unwrap().clone()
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

#[async_trait]
pub trait AgentTool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn risk(&self) -> ToolRisk;
    fn parameters_schema(&self) -> Value;
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput>;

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

#[derive(Clone, Default)]
pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn AgentTool>>,
}

impl ToolRegistry {
    pub fn with_default_tools() -> Self {
        let mut reg = Self::default();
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
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn AgentTool>> {
        self.tools.get(name).cloned()
    }

    pub fn definitions(&self) -> Vec<ToolDefinition> {
        self.tools.values().map(|t| t.to_definition()).collect()
    }

    pub fn names(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }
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
        let ctx = ToolContext {
            workspace: root.clone(),
            artifacts_dir: artifacts,
            memory_scope: "test_ws".into(),
            store,
            checkpoints: CheckpointStack::default(),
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
        assert_eq!(reg.names().len(), 35);

        // 1. Write file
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

        // 2. Read file
        let out = reg
            .get("read_file")
            .unwrap()
            .execute(json!({"path": "hello.txt"}), &ctx)
            .await
            .unwrap();
        assert!(out.ok && out.content.contains("line2"));

        // 3. Edit file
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

        // 4. Codex apply_patch (Add + Update)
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

        // 5. find_files + grep_search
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

        // 6. Undo checkpoint restores previous state
        let undo1 = ctx.checkpoints.undo_last().unwrap();
        assert!(undo1.is_some());
        assert!(!root.join("sub/added.rs").exists());
        let undo2 = ctx.checkpoints.undo_last().unwrap();
        assert!(undo2.is_some());
        assert!(std::fs::read_to_string(root.join("hello.txt"))
            .unwrap()
            .contains("line2_edited"));

        // 7. Workspace boundary safety check (parent escape & sibling prefix attack)
        assert!(ctx.resolve_path("../escape.txt", true).is_err());
        let sibling_prefix = format!("{}_sibling\\evil.txt", root.display());
        assert!(ctx.resolve_path(&sibling_prefix, true).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn test_shell_tool_and_denylist() {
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

        let _ = std::fs::remove_dir_all(&root);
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

        let nav = reg.get("browser_navigate").unwrap()
            .execute(json!({"url": "data:text/html,<title>NINE-Agent CDP</title><body><h1 id='h'>Hello Rust CDP</h1><button id='b' onclick=\"document.getElementById('h').textContent='Clicked!'\">Go</button></body>"}), &ctx)
            .await.unwrap();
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
