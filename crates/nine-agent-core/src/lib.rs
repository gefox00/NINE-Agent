//! Central Coding Agent Runtime (event-driven ReAct loop, approval gate, context compaction,
//! checkpoint/undo, persistent SQLite memory & sessions, NINE-Core telemetry integration).

use anyhow::{anyhow, Result};
use nine_core_client::{ClientConfig, LlmClient, StreamChunk};
use nine_memory::{load_workspace_rules, AgentStore};
use nine_protocol::{
    AgentEvent, ApprovalDecision, ApprovalMode, ChatMessage, FileCheckpoint, NineCoreTelemetry,
    SessionSummary, ToolRisk, TurnTimings,
};
use nine_tools::browser_tools::BrowserManager;
use nine_tools::mcp_client::McpManager;
use nine_tools::{CheckpointStack, ToolContext, ToolRegistry};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{broadcast, oneshot, Mutex, RwLock};

#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub workspace: PathBuf,
    pub db_path: PathBuf,
    pub artifacts_dir: PathBuf,
    pub client: ClientConfig,
    pub approval_mode: ApprovalMode,
    pub max_steps: usize,
}

impl AgentConfig {
    pub fn for_workspace(workspace: PathBuf) -> Self {
        let dot_dir = workspace.join(".nine-agent");
        Self {
            db_path: dot_dir.join("nine_agent.db"),
            artifacts_dir: dot_dir.join("artifacts"),
            workspace,
            client: ClientConfig::default(),
            approval_mode: ApprovalMode::AutoEdit,
            max_steps: 20,
        }
    }
}

pub struct AgentRuntime {
    pub config: AgentConfig,
    pub registry: ToolRegistry,
    pub tool_ctx: ToolContext,
    pub events_tx: broadcast::Sender<AgentEvent>,

    sessions: RwLock<HashMap<String, SessionState>>,
    active_session_id: RwLock<String>,
    approval_mode: RwLock<ApprovalMode>,
    always_approved: RwLock<HashSet<String>>,
    pending_approvals: Mutex<HashMap<String, oneshot::Sender<ApprovalDecision>>>,
    turn_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

#[derive(Debug, Clone)]
pub struct SessionState {
    pub id: String,
    pub title: String,
    pub messages: Vec<ChatMessage>,
}

impl SessionState {
    fn new(id: String) -> Self {
        Self {
            id,
            title: "New Session".into(),
            messages: Vec::new(),
        }
    }
}

fn new_session_id() -> String {
    format!("sess_{}", &uuid::Uuid::new_v4().simple().to_string()[..10])
}

impl AgentRuntime {
    #[allow(dead_code)]
    async fn active_session(&self) -> Arc<Mutex<()>> {
        self.turn_lock_for(&self.active_session_id.read().await.clone())
            .await
    }
    async fn turn_lock_for(&self, id: &str) -> Arc<Mutex<()>> {
        let mut m = self.turn_locks.lock().await;
        m.entry(id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }
    async fn session_state(&self, id: &str) -> SessionState {
        self.sessions
            .read()
            .await
            .get(id)
            .cloned()
            .unwrap_or_else(|| SessionState::new(id.to_string()))
    }
    async fn with_session<R>(&self, id: &str, f: impl FnOnce(&mut SessionState) -> R) -> R {
        let mut map = self.sessions.write().await;
        let entry = map
            .entry(id.to_string())
            .or_insert_with(|| SessionState::new(id.to_string()));
        f(entry)
    }
    async fn ensure_session(&self, id: &str) {
        self.sessions
            .write()
            .await
            .entry(id.to_string())
            .or_insert_with(|| SessionState::new(id.to_string()));
    }
    async fn persist_session(&self, id: &str) {
        let st = self.session_state(id).await;
        let _ = self.tool_ctx.store.session_save(
            &st.id,
            &st.title,
            self.config.workspace.to_string_lossy().as_ref(),
            &st.messages,
        );
    }
}

impl AgentRuntime {
    pub fn new(config: AgentConfig) -> Result<Arc<Self>> {
        std::fs::create_dir_all(&config.artifacts_dir)?;
        let store = AgentStore::open(&config.db_path)?;
        let llm_client = LlmClient::new(config.client.clone())?;
        let memory_scope = config
            .workspace
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("workspace")
            .to_string();

        let tool_ctx = ToolContext {
            workspace: config.workspace.clone(),
            artifacts_dir: config.artifacts_dir.clone(),
            memory_scope,
            store,
            checkpoints: CheckpointStack::default(),
            llm_client,
            browser: BrowserManager::default(),
            mcp: McpManager::for_workspace(&config.workspace),
        };

        let registry = ToolRegistry::with_default_tools();
        let (events_tx, _) = broadcast::channel(512);
        let session_id = new_session_id();
        let mode = config.approval_mode;

        let mut sessions = HashMap::new();
        sessions.insert(session_id.clone(), SessionState::new(session_id.clone()));
        Ok(Arc::new(Self {
            config,
            registry,
            tool_ctx,
            events_tx,
            sessions: RwLock::new(sessions),
            active_session_id: RwLock::new(session_id),
            approval_mode: RwLock::new(mode),
            always_approved: RwLock::new(HashSet::new()),
            pending_approvals: Mutex::new(HashMap::new()),
            turn_locks: Mutex::new(HashMap::new()),
        }))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<AgentEvent> {
        self.events_tx.subscribe()
    }

    pub async fn approval_mode(&self) -> ApprovalMode {
        *self.approval_mode.read().await
    }

    pub async fn set_approval_mode(&self, mode: ApprovalMode) {
        *self.approval_mode.write().await = mode;
        let sid = self.session_id().await;
        let _ = self.events_tx.send(AgentEvent::Info {
            session_id: sid,
            message: format!("Approval mode switched to `{}`", mode.as_str()),
        });
    }

    pub async fn session_id(&self) -> String {
        self.active_session_id.read().await.clone()
    }

    pub async fn session_title(&self) -> String {
        self.session_state(&self.session_id().await).await.title
    }

    pub async fn messages_snapshot(&self) -> Vec<ChatMessage> {
        self.session_state(&self.session_id().await).await.messages
    }

    pub async fn messages_for(&self, id: &str) -> Vec<ChatMessage> {
        self.session_state(id).await.messages
    }

    pub async fn session_summaries(&self) -> Vec<SessionSummary> {
        let mut out = Vec::new();
        for st in self.sessions.read().await.values() {
            out.push(SessionSummary {
                id: st.id.clone(),
                title: st.title.clone(),
                workspace: self.config.workspace.to_string_lossy().to_string(),
                message_count: st.messages.len(),
                created_at: String::new(),
                updated_at: String::new(),
            });
        }
        out.sort_by_key(|a| std::cmp::Reverse(a.message_count));
        out
    }

    pub async fn new_session(&self) -> String {
        let id = new_session_id();
        self.ensure_session(&id).await;
        *self.active_session_id.write().await = id.clone();
        id
    }

    pub async fn switch_session(&self, id: &str) -> Result<()> {
        if let Some((sum, msgs)) = self.tool_ctx.store.session_load(id)? {
            self.with_session(id, |st| {
                st.title = sum.title;
                st.messages = msgs;
            })
            .await;
        } else {
            self.ensure_session(id).await;
        }
        *self.active_session_id.write().await = id.to_string();
        Ok(())
    }

    pub async fn delete_session(&self, id: &str) -> Result<()> {
        self.sessions.write().await.remove(id);
        if self.active_session_id.read().await.as_str() == id {
            *self.active_session_id.write().await = new_session_id();
        }
        self.tool_ctx.store.session_delete(id)?;
        Ok(())
    }

    pub fn checkpoints(&self) -> Vec<FileCheckpoint> {
        self.tool_ctx.checkpoints.list()
    }

    pub async fn estimate_context_tokens(&self) -> usize {
        let msgs = self.session_state(&self.session_id().await).await.messages;
        let chars: usize = msgs
            .iter()
            .map(|m| {
                m.content.as_ref().map(|s| s.len()).unwrap_or(0)
                    + m.tool_calls
                        .as_ref()
                        .map(|t| {
                            t.iter()
                                .map(|c| c.function.arguments.len() + c.function.name.len())
                                .sum()
                        })
                        .unwrap_or(0)
            })
            .sum();
        (chars / 3).max(msgs.len() * 12) + 800
    }

    /// Resolves a pending interactive approval request from TUI or Web UI.
    pub async fn resolve_approval(&self, request_id: &str, decision: ApprovalDecision) -> bool {
        if let Some(tx) = self.pending_approvals.lock().await.remove(request_id) {
            let _ = tx.send(decision);
            true
        } else {
            false
        }
    }

    pub async fn fetch_telemetry(&self) -> NineCoreTelemetry {
        let tel = self.tool_ctx.llm_client.fetch_nine_core_telemetry().await;
        let _ = self.events_tx.send(AgentEvent::TelemetryUpdated {
            telemetry: tel.clone(),
        });
        tel
    }

    fn build_system_prompt(&self) -> String {
        let ws = self.config.workspace.display();
        let rules = load_workspace_rules(&self.config.workspace);
        let pinned = self
            .tool_ctx
            .store
            .memory_pinned(&self.tool_ctx.memory_scope, 12)
            .unwrap_or_default();

        let mut prompt = format!(
            "You are NINE-Agent, an autonomous general-purpose Rust coding & desktop/browser agent powered by Project NINE-Core.\n\
             Workspace root: {ws}\n\
             OS: Windows 11 (PowerShell)\n\n\
             Capabilities & Tools:\n\
             - Files & Code: read_file, write_file, edit_file, apply_patch (Codex `*** Begin Patch` format), list_dir, find_files, grep_search\n\
             - Git & Shell: git_status, git_diff, git_log, run_command\n\
             - PC-Use (Windows Desktop): pc_screenshot, pc_list_windows, pc_focus_window, pc_mouse, pc_keyboard, pc_clipboard, pc_ui_tree\n\
             - Browser (Isolated CDP Chrome/Edge): browser_launch, browser_navigate, browser_snapshot, browser_click, browser_type, browser_eval_js, browser_screenshot, browser_close, web_fetch\n\
             - Persistent Memory (SQLite FTS5): memory_store, memory_search, memory_list, memory_delete\n\
             - NINE-Core Engine Control: nine_core_status, nine_core_switch_profile\n\
             - MCP Bridge: mcp_list_tools, mcp_call_tool\n\n\
             Operating Guidelines:\n\
             1. Always inspect existing files before editing. Prefer minimal, surgical `edit_file` or `apply_patch` changes.\n\
             2. After code changes, run relevant build/test commands with `run_command` to verify your work.\n\
             3. Use `memory_search` when past project context may help, and `memory_store` to record durable decisions or bug fixes.\n\
             4. For browser tasks, inspect interactive indices with `browser_snapshot` before clicking/typing, and close the browser when finished.\n\
             5. For PC-Use tasks, inspect `pc_list_windows` or `pc_ui_tree` before sending mouse/keyboard input.\n\
             6. Respond concisely in the user's language (Japanese when asked in Japanese).\n"
        );

        if !pinned.is_empty() {
            prompt.push_str("\n### Pinned Persistent Memories\n");
            for m in pinned {
                prompt.push_str(&format!(
                    "- [{}|{}] {}: {}\n",
                    m.scope, m.category, m.title, m.content
                ));
            }
        }
        if !rules.is_empty() {
            prompt.push('\n');
            prompt.push_str(&rules);
            prompt.push('\n');
        }
        prompt
    }

    /// Handles built-in slash commands (`/help`, `/mode`, `/compact`, `/undo`, `/diff`, `/memory`, `/sessions`, `/resume`, `/profile`, `/clear`).
    /// Returns `Some(response_text)` if handled as a slash command; `None` if it should go to the LLM.
    pub async fn try_handle_slash_command(&self, input: &str) -> Result<Option<String>> {
        let trimmed = input.trim();
        if !trimmed.starts_with('/') {
            return Ok(None);
        }
        let mut parts = trimmed.splitn(2, ' ');
        let cmd = parts.next().unwrap_or("").to_ascii_lowercase();
        let arg = parts.next().unwrap_or("").trim();

        let reply = match cmd.as_str() {
            "/help" => {
                "Slash Commands:\n\
                 /mode <suggest|auto-edit|full-auto>  承認モード切替\n\
                 /profile <BALANCED|CODING|AGENTIC|LONG_CONTEXT|VISION>  NINE-Core プロファイル切替\n\
                 /undo                                直前のファイル編集チェックポイントを元に戻す\n\
                 /diff                                ワークスペースの git diff を表示\n\
                 /compact                             会話コンテキストを圧縮してトークン節約\n\
                 /memory [query]                      永続記憶の一覧または検索\n\
                 /sessions                            保存済みセッション一覧\n\
                 /resume <session_id>                 過去セッションを再開\n\
                 /tools                               登録済みツール一覧\n\
                 /clear                               現在の会話履歴をクリア\n".to_string()
            }
            "/mode" => {
                if arg.is_empty() {
                    format!("Current approval mode: `{}`", self.approval_mode().await.as_str())
                } else if let Some(m) = ApprovalMode::parse(arg) {
                    self.set_approval_mode(m).await;
                    format!("Approval mode set to `{}`.", m.as_str())
                } else {
                    "Unknown mode. Use: suggest | auto-edit | full-auto".to_string()
                }
            }
            "/undo" => match self.tool_ctx.checkpoints.undo_last()? {
                Some(msg) => msg,
                None => "No file checkpoints to undo.".to_string(),
            },
            "/diff" => {
                let tool = self.registry.get("git_diff").unwrap();
                let out = tool.execute(serde_json::json!({}), &self.tool_ctx).await?;
                out.content
            }
            "/compact" => self.compact_history().await?,
            "/memory" => {
                let items = if arg.is_empty() {
                    self.tool_ctx.store.memory_list(Some(&self.tool_ctx.memory_scope), 20)?
                } else {
                    self.tool_ctx.store.memory_search(arg, Some(&self.tool_ctx.memory_scope), None, 15)?
                };
                if items.is_empty() {
                    "No memories found.".to_string()
                } else {
                    items
                        .into_iter()
                        .map(|m| {
                            format!(
                                "#{} [{}|{}]{} {}: {}",
                                m.id,
                                m.scope,
                                m.category,
                                if m.pinned { " [PINNED]" } else { "" },
                                m.title,
                                m.content
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                }
            }
            "/sessions" => {
                let list = self.tool_ctx.store.session_list(20)?;
                if list.is_empty() {
                    "No saved sessions yet.".to_string()
                } else {
                    list.into_iter()
                        .map(|s| format!("{} | {} msgs | {} | {}", s.id, s.message_count, s.updated_at, s.title))
                        .collect::<Vec<_>>()
                        .join("\n")
                }
            }
            "/resume" => {
                if arg.is_empty() {
                    "Usage: /resume <session_id>".to_string()
                } else if let Some((sum, msgs)) = self.tool_ctx.store.session_load(arg)? {
                    self.with_session(&sum.id, |st| { st.title = sum.title.clone(); st.messages = msgs; }).await;
                    *self.active_session_id.write().await = sum.id.clone();
                    format!("Resumed session `{}` ({} messages): {}", sum.id, sum.message_count, sum.title)
                } else {
                    format!("Session `{arg}` not found.")
                }
            }
            "/profile" => {
                if arg.is_empty() {
                    let tel = self.fetch_telemetry().await;
                    format!("NINE-Core connected={} state={} profile={} model={}", tel.connected, tel.state, tel.profile, tel.model_name)
                } else {
                    let prof = arg.to_ascii_uppercase();
                    let _ = self.tool_ctx.llm_client.switch_nine_core_profile(&prof, None).await?;
                    format!("Switched NINE-Core profile to `{prof}`.")
                }
            }
            "/tools" => {
                let names = self.registry.names();
                format!("Registered tools ({}):\n{}", names.len(), names.join(", "))
            }
            "/clear" => {
                let id = self.new_session().await;
                format!("Cleared conversation and started a fresh session `{id}`.")
            }
            _ => return Ok(None),
        };

        let sid = self.session_id().await;
        let _ = self.events_tx.send(AgentEvent::Info {
            session_id: sid,
            message: reply.clone(),
        });
        Ok(Some(reply))
    }

    pub async fn compact_history(&self) -> Result<String> {
        let sid = self.session_id().await;
        let mut msgs = self
            .with_session(&sid, |st| std::mem::take(&mut st.messages))
            .await;
        if msgs.len() <= 6 {
            self.with_session(&sid, |st| st.messages = msgs).await;
            return Ok("History is already compact (<= 6 messages).".to_string());
        }
        let keep_tail = 4usize;
        let split_at = msgs.len().saturating_sub(keep_tail);
        let older: Vec<ChatMessage> = msgs.drain(..split_at).collect();
        let mut digest = String::from("[Compacted conversation summary]\n");
        for m in &older {
            let role = format!("{:?}", m.role);
            let txt: String = m
                .content
                .as_deref()
                .unwrap_or("")
                .chars()
                .take(160)
                .collect();
            if !txt.trim().is_empty() {
                digest.push_str(&format!("- {role}: {}\n", txt.replace('\n', " ")));
            }
        }
        msgs.insert(0, ChatMessage::assistant(Some(digest), None, None));
        let remaining = msgs.len();
        self.with_session(&sid, |st| st.messages = msgs).await;
        self.persist_session(&sid).await;
        Ok(format!(
            "Compacted {} older messages into 1 summary entry ({} messages remaining).",
            older.len(),
            remaining
        ))
    }

    pub async fn list_sessions(&self) -> Result<Vec<SessionSummary>> {
        self.tool_ctx.store.session_list(30)
    }

    pub async fn resume_session(&self, id: &str) -> Result<SessionSummary> {
        let Some((sum, msgs)) = self.tool_ctx.store.session_load(id)? else {
            return Err(anyhow!("Session '{id}' not found"));
        };
        self.with_session(&sum.id, |st| {
            st.title = sum.title.clone();
            st.messages = msgs;
        })
        .await;
        *self.active_session_id.write().await = sum.id.clone();
        Ok(sum)
    }

    async fn check_approval(
        &self,
        call_id: &str,
        tool_name: &str,
        arguments: &str,
        risk: ToolRisk,
    ) -> ApprovalDecision {
        let mode = self.approval_mode().await;
        let auto = match mode {
            ApprovalMode::FullAuto => true,
            ApprovalMode::AutoEdit => matches!(risk, ToolRisk::ReadOnly | ToolRisk::WorkspaceEdit),
            ApprovalMode::Suggest => matches!(risk, ToolRisk::ReadOnly),
        };
        if auto || self.always_approved.read().await.contains(tool_name) {
            return ApprovalDecision::ApproveOnce;
        }

        // If nobody is listening for events (e.g. headless mode without UI), deny unsafe action
        if self.events_tx.receiver_count() == 0 {
            return ApprovalDecision::Deny;
        }

        let req_id = format!("appr_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let (tx, rx) = oneshot::channel();
        self.pending_approvals
            .lock()
            .await
            .insert(req_id.clone(), tx);

        let sid = self.session_id().await;
        let _ = self.events_tx.send(AgentEvent::ApprovalRequired {
            session_id: sid,
            request_id: req_id.clone(),
            call_id: call_id.to_string(),
            tool_name: tool_name.to_string(),
            arguments: arguments.to_string(),
            risk,
            reason: format!(
                "Approval mode `{}` requires confirmation for `{tool_name}` ({risk:?})",
                mode.as_str()
            ),
        });

        let dec = rx.await.unwrap_or(ApprovalDecision::Deny);
        if dec == ApprovalDecision::ApproveAlwaysForTool {
            self.always_approved
                .write()
                .await
                .insert(tool_name.to_string());
        }
        dec
    }

    /// Executes a full user turn (ReAct streaming + tool execution + session persistence).
    pub async fn run_turn(&self, user_input: &str) -> Result<String> {
        let sid = self.session_id().await;
        let lock = self.turn_lock_for(&sid).await;
        let _guard = lock.lock().await;

        if let Some(slash_reply) = self.try_handle_slash_command(user_input).await? {
            return Ok(slash_reply);
        }

        let turn_id = format!("turn_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let _ = self.events_tx.send(AgentEvent::TurnStarted {
            session_id: sid.clone(),
            turn_id: turn_id.clone(),
            user_input: user_input.to_string(),
        });

        self.with_session(&sid, |st| {
            if st.messages.is_empty() {
                st.title = user_input.chars().take(48).collect();
            }
            st.messages.push(ChatMessage::user(user_input));
        })
        .await;

        let tool_defs = self.registry.definitions();
        let mut final_text = String::new();
        let mut last_timings = TurnTimings::default();
        let mut steps = 0usize;

        for step in 0..self.config.max_steps {
            steps = step + 1;
            let system_prompt = self.build_system_prompt();
            let mut request_msgs = vec![ChatMessage::system(system_prompt)];
            request_msgs.extend(self.session_state(&sid).await.messages.iter().cloned());

            let tx = self.events_tx.clone();
            let sid_c = sid.clone();
            let comp = self
                .tool_ctx
                .llm_client
                .chat_stream(&request_msgs, &tool_defs, move |chunk| match chunk {
                    StreamChunk::Content(delta) => {
                        let _ = tx.send(AgentEvent::ContentDelta {
                            session_id: sid_c.clone(),
                            delta,
                        });
                    }
                    StreamChunk::Reasoning(delta) => {
                        let _ = tx.send(AgentEvent::ReasoningDelta {
                            session_id: sid_c.clone(),
                            delta,
                        });
                    }
                })
                .await;

            let comp = match comp {
                Ok(c) => c,
                Err(e) => {
                    let msg = format!("LLM error: {e}");
                    let _ = self.events_tx.send(AgentEvent::Error {
                        session_id: sid.clone(),
                        message: msg.clone(),
                    });
                    return Err(anyhow!(msg));
                }
            };

            last_timings = comp.timings.clone();
            let assistant_msg = ChatMessage::assistant(
                if comp.content.is_empty() {
                    None
                } else {
                    Some(comp.content.clone())
                },
                if comp.reasoning.is_empty() {
                    None
                } else {
                    Some(comp.reasoning.clone())
                },
                if comp.tool_calls.is_empty() {
                    None
                } else {
                    Some(comp.tool_calls.clone())
                },
            );
            self.with_session(&sid, |st| st.messages.push(assistant_msg))
                .await;

            if comp.tool_calls.is_empty() {
                final_text = comp.content;
                break;
            }

            // Execute each requested tool sequentially with approval & live events
            for tc in comp.tool_calls {
                let tname = tc.function.name.clone();
                let targs_raw = tc.function.arguments.clone();
                let Some(tool) = self.registry.get(&tname) else {
                    let err_out = nine_protocol::ToolOutput::err(format!("Unknown tool '{tname}'"));
                    let _ = self.events_tx.send(AgentEvent::ToolCallCompleted {
                        session_id: sid.clone(),
                        call_id: tc.id.clone(),
                        name: tname.clone(),
                        output: err_out.clone(),
                        duration_ms: 0,
                    });
                    self.with_session(&sid, |st| {
                        st.messages
                            .push(ChatMessage::tool(tc.id, tname, err_out.content))
                    })
                    .await;
                    continue;
                };

                let risk = tool.risk();
                let _ = self.events_tx.send(AgentEvent::ToolCallStarted {
                    session_id: sid.clone(),
                    call_id: tc.id.clone(),
                    name: tname.clone(),
                    arguments: targs_raw.clone(),
                    risk,
                });

                let decision = self.check_approval(&tc.id, &tname, &targs_raw, risk).await;
                let t_exec = Instant::now();
                let tool_out = if decision == ApprovalDecision::Deny {
                    nine_protocol::ToolOutput::err(format!(
                        "User denied execution of tool '{tname}'."
                    ))
                } else {
                    let parsed_args: Value =
                        serde_json::from_str(&targs_raw).unwrap_or_else(|_| serde_json::json!({}));
                    match tool.execute(parsed_args, &self.tool_ctx).await {
                        Ok(o) => o,
                        Err(e) => {
                            nine_protocol::ToolOutput::err(format!("Tool '{tname}' error: {e}"))
                        }
                    }
                };
                let duration_ms = t_exec.elapsed().as_millis() as u64;

                let _ = self.events_tx.send(AgentEvent::ToolCallCompleted {
                    session_id: sid.clone(),
                    call_id: tc.id.clone(),
                    name: tname.clone(),
                    output: tool_out.clone(),
                    duration_ms,
                });

                self.with_session(&sid, |st| {
                    st.messages
                        .push(ChatMessage::tool(tc.id, tname, tool_out.content))
                })
                .await;
            }
        }

        // Persist session after every completed turn
        self.persist_session(&sid).await;

        let est_ctx = self.estimate_context_tokens().await;
        let _ = self.events_tx.send(AgentEvent::TurnCompleted {
            session_id: sid.clone(),
            turn_id,
            final_text: final_text.clone(),
            timings: last_timings,
            steps,
            estimated_context_tokens: est_ctx,
        });

        Ok(final_text)
    }
}
