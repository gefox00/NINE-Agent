//! Multi-Transport Model Context Protocol (MCP) Client & ToolRouter (v0.4.0).
//!
//! Supported transports:
//! - `stdio`: JSON-RPC 2.0 child process (`.kill_on_drop(true)`, timeout, cancellation)
//! - `streamable_http`: MCP `2025-03-26` / `2024-11-05` POST endpoint returning either
//!   `application/json` or `text/event-stream` (SSE), preserving `Mcp-Session-Id`.
//!
//! Features:
//! - Accepts both `"servers"` and Claude-style `"mcpServers"` keys in `.nine-agent/mcp.json`.
//! - Secret redaction on all headers/env/error messages and status snapshots.
//! - Per-server health state, reconnect on dropped connection, and `read_only_only` guard.
//! - Cached namespaced tool catalog (`<namespace>.<tool>`) + progressive `mcp_discover` search.
//! - Usage/latency/success-rate telemetry per namespaced tool for `ToolRouter` selection.

use crate::web_search::redact_secrets;
use crate::{AgentTool, ToolContext};
use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use chrono::Utc;
use nine_protocol::{SideEffectClass, ToolCategory, ToolOutput, ToolRisk};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

const DEFAULT_TIMEOUT_SECS: u64 = 20;
const MCP_PROTOCOL_VERSION: &str = "2025-03-26";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct McpConfigFile {
    #[serde(default, alias = "mcpServers")]
    pub servers: BTreeMap<String, McpServerSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct McpServerSpec {
    #[serde(default)]
    pub transport: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub auth_env: Option<String>,
    #[serde(default)]
    pub namespace: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub read_only_only: bool,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub cost_tier: Option<String>,
    #[serde(default)]
    pub license_note: Option<String>,
}

fn default_true() -> bool {
    true
}

impl McpServerSpec {
    pub fn effective_transport(&self) -> &'static str {
        if let Some(t) = self.transport.as_deref() {
            match t.trim().to_ascii_lowercase().as_str() {
                "http" | "streamable_http" | "streamable-http" => return "streamable_http",
                "stdio" => return "stdio",
                _ => {}
            }
        }
        if self.url.as_deref().is_some_and(|u| !u.trim().is_empty()) {
            "streamable_http"
        } else {
            "stdio"
        }
    }

    pub fn effective_namespace(&self, server_name: &str) -> String {
        self.namespace
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(server_name)
            .to_string()
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_secs(
            self.timeout_secs
                .unwrap_or(DEFAULT_TIMEOUT_SECS)
                .clamp(3, 120),
        )
    }

    fn auth_token(&self) -> Option<String> {
        let key = self.auth_env.as_deref()?.trim();
        if key.is_empty() {
            return None;
        }
        std::env::var(key)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }

    fn redacted_error(&self, msg: &str) -> String {
        let mut out = redact_secrets(msg);
        for val in self.env.values().chain(self.headers.values()) {
            if val.len() >= 8 && out.contains(val) {
                out = out.replace(val, "[REDACTED]");
            }
        }
        if let Some(tok) = self.auth_token() {
            if tok.len() >= 8 && out.contains(&tok) {
                out = out.replace(&tok, "[REDACTED]");
            }
        }
        out
    }
}

struct StdioConn {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    protocol_version: Option<String>,
    server_info: Option<String>,
    /// W3: kill-on-close Job Object guard. Must stay alive for the
    /// child's lifetime; dropping it kills the whole server tree.
    /// `None` when assignment failed (child resumed, UNVERIFIED).
    #[cfg(windows)]
    _job_guard: Option<crate::proc_tree::JobGuard>,
}

impl StdioConn {
    /// W1: reap the whole server process tree before the child is dropped.
    /// `kill_on_drop` alone only terminates the direct child on Windows.
    async fn reap(&mut self) {
        let outcome = crate::proc_tree::reap_child_tree(&mut self.child).await;
        if !outcome.is_tree_reaped() {
            tracing::warn!(?outcome, "MCP stdio server tree may still be alive");
        }
    }

    async fn rpc(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let mut line = serde_json::to_string(&msg)?;
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).await?;
        self.stdin.flush().await?;

        let mut buf = String::new();
        for _ in 0..64 {
            buf.clear();
            let read_res = tokio::select! {
                _ = cancel.cancelled() => {
                    self.reap().await;
                    return Err(anyhow!("MCP stdio RPC cancelled for {method}"));
                }
                r = tokio::time::timeout(timeout, self.stdout.read_line(&mut buf)) => {
                    match r {
                        Ok(res) => res,
                        Err(_) => {
                            self.reap().await;
                            return Err(anyhow!("MCP RPC timeout ({}s) for {method}", timeout.as_secs()));
                        }
                    }
                }
            };
            let n = read_res?;
            if n == 0 {
                return Err(anyhow!("MCP server closed stdout"));
            }
            if let Ok(v) = serde_json::from_str::<Value>(buf.trim()) {
                if v.get("id").and_then(|x| x.as_u64()) == Some(id) {
                    if let Some(err) = v.get("error") {
                        return Err(anyhow!("MCP error: {err}"));
                    }
                    return Ok(v.get("result").cloned().unwrap_or(Value::Null));
                }
            }
        }
        Err(anyhow!("MCP RPC did not return matching id"))
    }

    /// Best-effort synchronous tree reap for `Drop` (no async runtime
    /// available). `kill_on_drop` only kills the direct child on Windows.
    fn reap_tree_sync(&mut self) {
        if let Some(pid) = self.child.id() {
            let outcome = crate::proc_tree::kill_process_tree_sync(pid);
            if !outcome.is_tree_killed() {
                tracing::warn!(
                    ?outcome,
                    "MCP stdio conn drop: process tree may still be alive"
                );
            }
        }
    }
}

impl Drop for StdioConn {
    fn drop(&mut self) {
        self.reap_tree_sync();
    }
}

impl StdioConn {
    async fn notify(&mut self, method: &str, params: Value) {
        let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        if let Ok(mut line) = serde_json::to_string(&msg) {
            line.push('\n');
            let _ = self.stdin.write_all(line.as_bytes()).await;
            let _ = self.stdin.flush().await;
        }
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

#[derive(Debug, Clone)]
struct HttpConn {
    url: String,
    session_id: Option<String>,
    next_id: u64,
    protocol_version: Option<String>,
    server_info: Option<String>,
}

/// Parses a Streamable HTTP response body that may be plain JSON or SSE (`data: {...}`).
pub fn parse_streamable_http_jsonrpc(content_type: &str, body: &str, id: u64) -> Result<Value> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("Empty Streamable HTTP MCP response"));
    }
    let looks_sse = content_type
        .to_ascii_lowercase()
        .contains("text/event-stream")
        || trimmed.starts_with("event:")
        || trimmed.starts_with("data:");
    if !looks_sse {
        let v: Value = serde_json::from_str(trimmed).with_context(|| {
            format!(
                "Invalid JSON MCP response: {}",
                &trimmed[..trimmed.len().min(200)]
            )
        })?;
        if let Some(err) = v.get("error") {
            return Err(anyhow!("MCP error: {err}"));
        }
        return Ok(v.get("result").cloned().unwrap_or(Value::Null));
    }

    let mut last_match: Option<Value> = None;
    let mut data_buf = String::new();
    for line in body.lines().chain(std::iter::once("")) {
        let l = line.trim_end_matches('\r');
        if let Some(rest) = l.strip_prefix("data:") {
            if !data_buf.is_empty() {
                data_buf.push('\n');
            }
            data_buf.push_str(rest.trim_start());
        } else if l.is_empty() && !data_buf.is_empty() {
            if let Ok(v) = serde_json::from_str::<Value>(&data_buf) {
                if v.get("id").and_then(|x| x.as_u64()) == Some(id) {
                    if let Some(err) = v.get("error") {
                        return Err(anyhow!("MCP error: {err}"));
                    }
                    last_match = Some(v.get("result").cloned().unwrap_or(Value::Null));
                }
            }
            data_buf.clear();
        }
    }
    last_match.ok_or_else(|| anyhow!("SSE MCP response contained no matching JSON-RPC id={id}"))
}

enum TransportConn {
    Stdio(Box<StdioConn>),
    Http(HttpConn),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedMcpTool {
    pub namespaced_name: String,
    pub server: String,
    pub namespace: String,
    pub tool_name: String,
    pub description: String,
    pub read_only_hint: Option<bool>,
    pub destructive_hint: Option<bool>,
    pub input_schema: Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct McpToolUsage {
    pub calls: u64,
    pub successes: u64,
    pub failures: u64,
    pub avg_latency_ms: f64,
    pub last_called_at: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct McpServerHealth {
    pub state: String,
    pub transport: String,
    pub namespace: String,
    pub enabled: bool,
    pub read_only_only: bool,
    pub cost_tier: String,
    pub license_note: Option<String>,
    pub protocol_version: Option<String>,
    pub server_info: Option<String>,
    pub tool_count: usize,
    pub last_ok_at: Option<String>,
    pub last_error_at: Option<String>,
    pub last_error: Option<String>,
    pub last_latency_ms: Option<u64>,
    pub consecutive_failures: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpStatusSnapshot {
    pub checked_at: String,
    pub config_path: Option<String>,
    pub servers: BTreeMap<String, McpServerHealth>,
    pub cached_tool_count: usize,
    pub tool_usage: BTreeMap<String, McpToolUsage>,
}

#[derive(Default)]
struct McpState {
    conns: BTreeMap<String, TransportConn>,
    health: BTreeMap<String, McpServerHealth>,
    catalog: Vec<CachedMcpTool>,
    usage: BTreeMap<String, McpToolUsage>,
}

#[derive(Clone, Default)]
pub struct McpManager {
    config_path: Option<PathBuf>,
    state: Arc<Mutex<McpState>>,
}

impl McpManager {
    pub fn for_workspace(workspace: &Path) -> Self {
        Self {
            config_path: Some(workspace.join(".nine-agent").join("mcp.json")),
            state: Arc::new(Mutex::new(McpState::default())),
        }
    }

    pub fn load_config_checked(&self) -> Result<McpConfigFile> {
        let Some(p) = &self.config_path else {
            return Ok(McpConfigFile::default());
        };
        if !p.exists() {
            return Ok(McpConfigFile::default());
        }
        let raw = std::fs::read_to_string(p)
            .with_context(|| format!("Failed to read MCP config at {}", p.display()))?;
        let cfg = serde_json::from_str::<McpConfigFile>(&raw)
            .with_context(|| format!("Invalid JSON in MCP config at {}", p.display()))?;
        Ok(cfg)
    }

    pub fn load_config(&self) -> McpConfigFile {
        self.load_config_checked().unwrap_or_default()
    }

    fn resolve_spec(&self, server_name: &str) -> Result<McpServerSpec> {
        let cfg = self.load_config_checked()?;
        let spec = cfg
            .servers
            .get(server_name)
            .ok_or_else(|| {
                anyhow!("MCP server '{server_name}' not configured in .nine-agent/mcp.json")
            })?
            .clone();
        if !spec.enabled {
            return Err(anyhow!(
                "MCP server '{server_name}' is disabled in mcp.json"
            ));
        }
        Ok(spec)
    }

    fn init_health_entry<'a>(
        state: &'a mut McpState,
        name: &str,
        spec: &McpServerSpec,
    ) -> &'a mut McpServerHealth {
        let h = state
            .health
            .entry(name.to_string())
            .or_insert_with(|| McpServerHealth {
                state: if spec.enabled { "idle" } else { "disabled" }.into(),
                ..Default::default()
            });
        h.transport = spec.effective_transport().into();
        h.namespace = spec.effective_namespace(name);
        h.enabled = spec.enabled;
        h.read_only_only = spec.read_only_only;
        h.cost_tier = spec
            .cost_tier
            .clone()
            .unwrap_or_else(|| "free_local_or_public".into());
        h.license_note = spec.license_note.clone();
        h
    }

    async fn http_rpc(
        conn: &mut HttpConn,
        spec: &McpServerSpec,
        method: &str,
        params: Value,
        cancel: CancellationToken,
    ) -> Result<Value> {
        conn.next_id += 1;
        let id = conn.next_id;
        let timeout = spec.timeout();
        let client = reqwest::Client::builder()
            .user_agent("NINE-Agent/0.4 (local MCP client)")
            .timeout(timeout)
            .build()?;
        let payload = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let mut req = client
            .post(&conn.url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .json(&payload);
        if let Some(sid) = &conn.session_id {
            req = req.header("Mcp-Session-Id", sid);
        }
        for (k, v) in &spec.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        if let Some(tok) = spec.auth_token() {
            req = req.bearer_auth(tok);
        }

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err(anyhow!("MCP HTTP RPC cancelled for {method}")),
            r = req.send() => r.map_err(|e| anyhow!("{}", spec.redacted_error(&e.to_string())))?,
        };
        let status = resp.status();
        if let Some(sid) = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.is_empty())
        {
            conn.session_id = Some(sid.to_string());
        }
        let ct = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let body = tokio::select! {
            _ = cancel.cancelled() => return Err(anyhow!("MCP HTTP body read cancelled for {method}")),
            b = resp.text() => b.map_err(|e| anyhow!("{}", spec.redacted_error(&e.to_string())))?,
        };
        if !status.is_success() {
            return Err(anyhow!(
                "MCP HTTP {status}: {}",
                spec.redacted_error(&body.chars().take(320).collect::<String>())
            ));
        }
        parse_streamable_http_jsonrpc(&ct, &body, id)
            .map_err(|e| anyhow!("{}", spec.redacted_error(&e.to_string())))
    }

    async fn connect_fresh(
        server_name: &str,
        spec: &McpServerSpec,
        cancel: CancellationToken,
    ) -> Result<(TransportConn, Option<String>, Option<String>)> {
        let init_params = json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "nine-agent", "version": "0.4.0" }
        });
        match spec.effective_transport() {
            "streamable_http" => {
                let url = spec
                    .url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
                    .ok_or_else(|| {
                        anyhow!("MCP server '{server_name}' missing valid http(s) 'url'")
                    })?
                    .to_string();
                let mut conn = HttpConn {
                    url,
                    session_id: None,
                    next_id: 0,
                    protocol_version: None,
                    server_info: None,
                };
                let res =
                    Self::http_rpc(&mut conn, spec, "initialize", init_params, cancel).await?;
                let pv = res
                    .get("protocolVersion")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let si = res.get("serverInfo").map(|v| {
                    let n = v.get("name").and_then(|x| x.as_str()).unwrap_or("?");
                    let ver = v.get("version").and_then(|x| x.as_str()).unwrap_or("?");
                    format!("{n}@{ver}")
                });
                conn.protocol_version = pv.clone();
                conn.server_info = si.clone();
                Ok((TransportConn::Http(conn), pv, si))
            }
            _ => {
                let cmd_str = spec
                    .command
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| anyhow!("MCP server '{server_name}' missing 'command'"))?;
                let mut cmd = Command::new(cmd_str);
                cmd.args(&spec.args)
                    .envs(&spec.env)
                    .kill_on_drop(true)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null());
                let (mut child, job_guard) = crate::proc_tree::spawn_suspended_tokio(cmd)
                    .await
                    .with_context(|| format!("Failed to launch MCP server '{server_name}'"))?;
                let stdin = child.stdin.take().ok_or_else(|| anyhow!("No MCP stdin"))?;
                let stdout = BufReader::new(
                    child
                        .stdout
                        .take()
                        .ok_or_else(|| anyhow!("No MCP stdout"))?,
                );
                let mut conn = StdioConn {
                    child,
                    stdin,
                    stdout,
                    next_id: 0,
                    protocol_version: None,
                    server_info: None,
                    #[cfg(windows)]
                    _job_guard: job_guard,
                };
                let res = match conn
                    .rpc("initialize", init_params, spec.timeout(), cancel)
                    .await
                {
                    Ok(v) => v,
                    Err(e) => {
                        conn.reap().await;
                        return Err(e);
                    }
                };
                conn.notify("notifications/initialized", json!({})).await;
                let pv = res
                    .get("protocolVersion")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let si = res.get("serverInfo").map(|v| {
                    let n = v.get("name").and_then(|x| x.as_str()).unwrap_or("?");
                    let ver = v.get("version").and_then(|x| x.as_str()).unwrap_or("?");
                    format!("{n}@{ver}")
                });
                conn.protocol_version = pv.clone();
                conn.server_info = si.clone();
                Ok((TransportConn::Stdio(Box::new(conn)), pv, si))
            }
        }
    }

    async fn ensure_connected(
        &self,
        server_name: &str,
        spec: &McpServerSpec,
        cancel: CancellationToken,
    ) -> Result<()> {
        {
            let mut st = self.state.lock().await;
            let alive = match st.conns.get_mut(server_name) {
                Some(TransportConn::Stdio(c)) => c.is_alive(),
                Some(TransportConn::Http(_)) => true,
                None => false,
            };
            if alive {
                return Ok(());
            }
            // W1: reap a dead server's tree before dropping the connection.
            if let Some(TransportConn::Stdio(mut c)) = st.conns.remove(server_name) {
                c.reap().await;
            }
        }

        let t0 = Instant::now();
        match Self::connect_fresh(server_name, spec, cancel).await {
            Ok((conn, pv, si)) => {
                let ms = t0.elapsed().as_millis() as u64;
                let mut st = self.state.lock().await;
                st.conns.insert(server_name.to_string(), conn);
                let h = Self::init_health_entry(&mut st, server_name, spec);
                h.state = "connected".into();
                h.protocol_version = pv;
                h.server_info = si;
                h.last_ok_at = Some(Utc::now().to_rfc3339());
                h.last_latency_ms = Some(ms);
                h.consecutive_failures = 0;
                h.last_error = None;
                Ok(())
            }
            Err(e) => {
                let msg = spec.redacted_error(&e.to_string());
                let ms = t0.elapsed().as_millis() as u64;
                let mut st = self.state.lock().await;
                let h = Self::init_health_entry(&mut st, server_name, spec);
                h.state = "disconnected".into();
                h.consecutive_failures = h.consecutive_failures.saturating_add(1);
                h.last_error_at = Some(Utc::now().to_rfc3339());
                h.last_error = Some(msg.clone());
                h.last_latency_ms = Some(ms);
                Err(anyhow!("{msg}"))
            }
        }
    }

    pub async fn disconnect(&self, server_name: &str) {
        let mut st = self.state.lock().await;
        // W1: reap the server process tree before dropping the connection.
        if let Some(TransportConn::Stdio(mut c)) = st.conns.remove(server_name) {
            c.reap().await;
        }
        if let Some(h) = st.health.get_mut(server_name) {
            h.state = "disconnected".into();
        }
    }

    pub async fn list_tools(&self, server_name: &str) -> Result<Value> {
        self.list_tools_cancellable(server_name, CancellationToken::new())
            .await
    }

    pub async fn list_tools_cancellable(
        &self,
        server_name: &str,
        cancel: CancellationToken,
    ) -> Result<Value> {
        let spec = self.resolve_spec(server_name)?;
        self.ensure_connected(server_name, &spec, cancel.clone())
            .await?;
        let t0 = Instant::now();
        let rpc_res = {
            let mut st = self.state.lock().await;
            let conn = st
                .conns
                .get_mut(server_name)
                .ok_or_else(|| anyhow!("MCP connection '{server_name}' closed unexpectedly"))?;
            match conn {
                TransportConn::Stdio(c) => {
                    c.rpc("tools/list", json!({}), spec.timeout(), cancel).await
                }
                TransportConn::Http(c) => {
                    Self::http_rpc(c, &spec, "tools/list", json!({}), cancel).await
                }
            }
        };
        let ms = t0.elapsed().as_millis() as u64;
        match rpc_res {
            Ok(val) => {
                let ns = spec.effective_namespace(server_name);
                let mut entries = Vec::new();
                if let Some(arr) = val.get("tools").and_then(|v| v.as_array()) {
                    for t in arr {
                        let Some(tname) = t.get("name").and_then(|v| v.as_str()) else {
                            continue;
                        };
                        let desc = t
                            .get("description")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let ro = t
                            .pointer("/annotations/readOnlyHint")
                            .and_then(|v| v.as_bool());
                        let destr = t
                            .pointer("/annotations/destructiveHint")
                            .and_then(|v| v.as_bool());
                        let schema = t
                            .get("inputSchema")
                            .cloned()
                            .unwrap_or_else(|| json!({ "type": "object" }));
                        entries.push(CachedMcpTool {
                            namespaced_name: format!("{ns}.{tname}"),
                            server: server_name.to_string(),
                            namespace: ns.clone(),
                            tool_name: tname.to_string(),
                            description: desc,
                            read_only_hint: ro,
                            destructive_hint: destr,
                            input_schema: schema,
                        });
                    }
                }
                let count = entries.len();
                let mut st = self.state.lock().await;
                st.catalog.retain(|c| c.server != server_name);
                st.catalog.extend(entries);
                let h = Self::init_health_entry(&mut st, server_name, &spec);
                h.state = "connected".into();
                h.tool_count = count;
                h.last_ok_at = Some(Utc::now().to_rfc3339());
                h.last_latency_ms = Some(ms);
                h.consecutive_failures = 0;
                h.last_error = None;
                Ok(val)
            }
            Err(e) => {
                let msg = spec.redacted_error(&e.to_string());
                let mut st = self.state.lock().await;
                st.conns.remove(server_name);
                let h = Self::init_health_entry(&mut st, server_name, &spec);
                h.state = "degraded".into();
                h.consecutive_failures = h.consecutive_failures.saturating_add(1);
                h.last_error_at = Some(Utc::now().to_rfc3339());
                h.last_error = Some(msg.clone());
                h.last_latency_ms = Some(ms);
                Err(anyhow!("{msg}"))
            }
        }
    }

    pub async fn call_tool(
        &self,
        server_name: &str,
        tool_name: &str,
        arguments: Value,
    ) -> Result<Value> {
        self.call_tool_cancellable(server_name, tool_name, arguments, CancellationToken::new())
            .await
    }

    pub async fn call_tool_cancellable(
        &self,
        server_name: &str,
        tool_name: &str,
        arguments: Value,
        cancel: CancellationToken,
    ) -> Result<Value> {
        let spec = self.resolve_spec(server_name)?;
        let ns = spec.effective_namespace(server_name);
        let ns_key = format!("{ns}.{tool_name}");

        // Enforce read_only_only policy when server annotation explicitly flags mutating/destructive
        if spec.read_only_only {
            let blocked = {
                let st = self.state.lock().await;
                st.catalog
                    .iter()
                    .find(|c| c.server == server_name && c.tool_name == tool_name)
                    .map(|c| c.destructive_hint == Some(true) || c.read_only_hint == Some(false))
                    .unwrap_or(false)
            };
            if blocked {
                return Err(anyhow!(
                    "MCP tool '{ns_key}' blocked by server read_only_only policy"
                ));
            }
        }

        self.ensure_connected(server_name, &spec, cancel.clone())
            .await?;
        let t0 = Instant::now();
        let params = json!({ "name": tool_name, "arguments": arguments });
        let rpc_res = {
            let mut st = self.state.lock().await;
            let conn = st
                .conns
                .get_mut(server_name)
                .ok_or_else(|| anyhow!("MCP connection '{server_name}' closed unexpectedly"))?;
            match conn {
                TransportConn::Stdio(c) => {
                    c.rpc("tools/call", params, spec.timeout(), cancel).await
                }
                TransportConn::Http(c) => {
                    Self::http_rpc(c, &spec, "tools/call", params, cancel).await
                }
            }
        };
        let ms = t0.elapsed().as_millis() as u64;
        let mut st = self.state.lock().await;
        let usage = st.usage.entry(ns_key).or_default();
        usage.calls += 1;
        usage.last_called_at = Some(Utc::now().to_rfc3339());
        if usage.calls == 1 {
            usage.avg_latency_ms = ms as f64;
        } else {
            usage.avg_latency_ms = usage.avg_latency_ms * 0.7 + (ms as f64) * 0.3;
        }

        match rpc_res {
            Ok(v) => {
                usage.successes += 1;
                usage.last_error = None;
                let h = Self::init_health_entry(&mut st, server_name, &spec);
                h.state = "connected".into();
                h.last_ok_at = Some(Utc::now().to_rfc3339());
                h.last_latency_ms = Some(ms);
                h.consecutive_failures = 0;
                h.last_error = None;
                Ok(v)
            }
            Err(e) => {
                let msg = spec.redacted_error(&e.to_string());
                usage.failures += 1;
                usage.last_error = Some(msg.clone());
                st.conns.remove(server_name);
                let h = Self::init_health_entry(&mut st, server_name, &spec);
                h.state = "degraded".into();
                h.consecutive_failures = h.consecutive_failures.saturating_add(1);
                h.last_error_at = Some(Utc::now().to_rfc3339());
                h.last_error = Some(msg.clone());
                h.last_latency_ms = Some(ms);
                Err(anyhow!("{msg}"))
            }
        }
    }

    /// Resolves `"<ns>.<tool>"` (or `"<server>.<tool>"`) and dispatches through `call_tool_cancellable`.
    pub async fn call_namespaced_cancellable(
        &self,
        namespaced: &str,
        arguments: Value,
        cancel: CancellationToken,
    ) -> Result<Value> {
        let cfg = self.load_config_checked()?;
        let (ns_part, tool_part) = namespaced
            .split_once('.')
            .ok_or_else(|| anyhow!("Expected '<namespace>.<tool>', got '{namespaced}'"))?;
        let srv = cfg
            .servers
            .iter()
            .find(|(name, spec)| {
                name.as_str() == ns_part || spec.effective_namespace(name) == ns_part
            })
            .map(|(name, _)| name.clone())
            .ok_or_else(|| anyhow!("No MCP server found for namespace '{ns_part}'"))?;
        self.call_tool_cancellable(&srv, tool_part, arguments, cancel)
            .await
    }

    /// Searches cached namespaced MCP tools (refreshing enabled servers lazily when `refresh = true`).
    pub async fn discover_tools(
        &self,
        query: &str,
        max_results: usize,
        refresh: bool,
        cancel: CancellationToken,
    ) -> Vec<CachedMcpTool> {
        if refresh {
            let cfg = self.load_config();
            for (name, spec) in cfg.servers {
                if !spec.enabled || cancel.is_cancelled() {
                    continue;
                }
                let _ = self.list_tools_cancellable(&name, cancel.clone()).await;
            }
        }
        let q = query.trim().to_ascii_lowercase();
        let terms: Vec<&str> = q.split_whitespace().collect();
        let st = self.state.lock().await;
        let mut scored: Vec<(i32, CachedMcpTool)> = st
            .catalog
            .iter()
            .filter_map(|t| {
                if terms.is_empty() {
                    return Some((1, t.clone()));
                }
                let hay = format!(
                    "{} {} {} {}",
                    t.namespaced_name, t.namespace, t.tool_name, t.description
                )
                .to_ascii_lowercase();
                let hits: i32 = terms.iter().filter(|term| hay.contains(**term)).count() as i32;
                if hits > 0 {
                    let boost = if let Some(u) = st.usage.get(&t.namespaced_name) {
                        if u.successes > 0 {
                            1
                        } else {
                            0
                        }
                    } else {
                        0
                    };
                    Some((hits * 10 + boost, t.clone()))
                } else {
                    None
                }
            })
            .collect();
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.namespaced_name.cmp(&b.1.namespaced_name))
        });
        scored
            .into_iter()
            .take(max_results.clamp(1, 30))
            .map(|(_, t)| t)
            .collect()
    }

    pub async fn health_check_all(&self, cancel: CancellationToken) -> McpStatusSnapshot {
        let cfg = self.load_config();
        for (name, spec) in &cfg.servers {
            if !spec.enabled || cancel.is_cancelled() {
                continue;
            }
            let _ = self.list_tools_cancellable(name, cancel.clone()).await;
        }
        self.status_snapshot().await
    }

    pub async fn status_snapshot(&self) -> McpStatusSnapshot {
        let cfg = self.load_config();
        let mut st = self.state.lock().await;
        for (name, spec) in &cfg.servers {
            Self::init_health_entry(&mut st, name, spec);
        }
        McpStatusSnapshot {
            checked_at: Utc::now().to_rfc3339(),
            config_path: self.config_path.as_ref().map(|p| p.display().to_string()),
            servers: st.health.clone(),
            cached_tool_count: st.catalog.len(),
            tool_usage: st.usage.clone(),
        }
    }
}

// ---------- Agent Tools ----------

pub struct McpListToolsTool;
#[async_trait]
impl AgentTool for McpListToolsTool {
    fn name(&self) -> &str {
        "mcp_list_tools"
    }
    fn description(&self) -> &str {
        "List configured MCP servers (stdio & Streamable HTTP from .nine-agent/mcp.json) or tools exposed by a specific MCP server."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Mcp
    }
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "server": { "type": "string", "description": "Optional MCP server name; omit to list configured servers" } }
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        self.execute_cancellable(args, ctx, CancellationToken::new())
            .await
    }
    async fn execute_cancellable(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        if let Some(srv) = args
            .get("server")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return match ctx.mcp.list_tools_cancellable(srv, cancel).await {
                Ok(res) => Ok(ToolOutput::ok(serde_json::to_string_pretty(&res)?)),
                Err(e) => Ok(ToolOutput::err(format!(
                    "mcp_list_tools failed for '{srv}': {e}"
                ))),
            };
        }
        let cfg = ctx.mcp.load_config();
        if cfg.servers.is_empty() {
            return Ok(ToolOutput::ok(
                "No MCP servers configured. Add servers to <workspace>/.nine-agent/mcp.json.",
            ));
        }
        let summary: Vec<Value> = cfg
            .servers
            .iter()
            .map(|(name, spec)| {
                json!({
                    "name": name,
                    "namespace": spec.effective_namespace(name),
                    "transport": spec.effective_transport(),
                    "enabled": spec.enabled,
                    "read_only_only": spec.read_only_only,
                    "cost_tier": spec.cost_tier,
                })
            })
            .collect();
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "servers": summary
        }))?))
    }
}

pub struct McpCallTool;
#[async_trait]
impl AgentTool for McpCallTool {
    fn name(&self) -> &str {
        "mcp_call_tool"
    }
    fn description(&self) -> &str {
        "Invoke a tool on a configured stdio or Streamable HTTP MCP server (accepts server+tool OR namespaced '<ns>.<tool>')."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::SystemAction
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Mcp
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::ExternalMcp
    }
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "namespaced_tool": { "type": "string", "description": "Optional '<namespace>.<tool>' shortcut (e.g. 'hf.hf_fs')" },
                "server": { "type": "string" },
                "tool": { "type": "string" },
                "arguments": { "type": "object" }
            }
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        self.execute_cancellable(args, ctx, CancellationToken::new())
            .await
    }
    async fn execute_cancellable(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let targs = args.get("arguments").cloned().unwrap_or_else(|| json!({}));
        let res = if let Some(ns) = args
            .get("namespaced_tool")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            ctx.mcp.call_namespaced_cancellable(ns, targs, cancel).await
        } else {
            let srv = args
                .get("server")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("missing 'server' or 'namespaced_tool'"))?;
            let tool = args
                .get("tool")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("missing 'tool'"))?;
            ctx.mcp
                .call_tool_cancellable(srv, tool, targs, cancel)
                .await
        };
        match res {
            Ok(v) => Ok(ToolOutput::ok(serde_json::to_string_pretty(&v)?)),
            Err(e) => Ok(ToolOutput::err(format!("mcp_call_tool failed: {e}"))),
        }
    }
}

pub struct McpStatusTool;
#[async_trait]
impl AgentTool for McpStatusTool {
    fn name(&self) -> &str {
        "mcp_status"
    }
    fn description(&self) -> &str {
        "Return redacted health, transport, protocol version, cached tool count, and ToolRouter usage stats for configured MCP servers."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Mcp
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }
    async fn execute(&self, _args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let snap = ctx.mcp.status_snapshot().await;
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&snap)?))
    }
}

pub struct McpDiscoverTool;
#[async_trait]
impl AgentTool for McpDiscoverTool {
    fn name(&self) -> &str {
        "mcp_discover"
    }
    fn description(&self) -> &str {
        "Search the cached namespaced MCP tool catalog (`<namespace>.<tool>`) on demand without loading every schema into context."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Mcp
    }
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Keywords (e.g. 'huggingface', 'space', 'avatar', 'unity')" },
                "max_results": { "type": "integer", "description": "Default 8, max 30" },
                "refresh": { "type": "boolean", "description": "Refresh enabled MCP servers before searching (default: false)" }
            }
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        self.execute_cancellable(args, ctx, CancellationToken::new())
            .await
    }
    async fn execute_cancellable(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
        let max_r = args
            .get("max_results")
            .and_then(|v| v.as_u64())
            .unwrap_or(8) as usize;
        let refresh = args
            .get("refresh")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let found = ctx.mcp.discover_tools(q, max_r, refresh, cancel).await;
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "query": q,
            "count": found.len(),
            "tools": found,
        }))?))
    }
}

pub struct McpHealthCheckTool;
#[async_trait]
impl AgentTool for McpHealthCheckTool {
    fn name(&self) -> &str {
        "mcp_health_check"
    }
    fn description(&self) -> &str {
        "Probe enabled MCP servers, refresh their tool catalogs, and report redacted connection status."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Mcp
    }
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }
    async fn execute(&self, _args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        self.execute_cancellable(json!({}), ctx, CancellationToken::new())
            .await
    }
    async fn execute_cancellable(
        &self,
        _args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let snap = ctx.mcp.health_check_all(cancel).await;
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&snap)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mcp_config_aliases_sse_parser_and_redaction() {
        let raw = r#"{
          "mcpServers": {
            "hf": {
              "transport": "streamable_http",
              "url": "https://huggingface.co/mcp?no_image_content=true",
              "namespace": "hf",
              "read_only_only": true,
              "enabled": true
            },
            "tunasync": {
              "command": "npx",
              "args": ["-y", "tunasync-unity-mcp"],
              "namespace": "unity",
              "enabled": false
            }
          }
        }"#;
        let cfg: McpConfigFile = serde_json::from_str(raw).unwrap();
        assert_eq!(cfg.servers.len(), 2);
        assert_eq!(cfg.servers["hf"].effective_transport(), "streamable_http");
        assert_eq!(cfg.servers["hf"].effective_namespace("hf"), "hf");
        assert!(!cfg.servers["tunasync"].enabled);

        let sse = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"hf_fs\"}]}}\n\n";
        let res = parse_streamable_http_jsonrpc("text/event-stream", sse, 2).unwrap();
        assert_eq!(res["tools"][0]["name"], "hf_fs");

        let json_body = r#"{"jsonrpc":"2.0","id":3,"result":{"ok":true}}"#;
        let jres = parse_streamable_http_jsonrpc("application/json", json_body, 3).unwrap();
        assert_eq!(jres["ok"], true);

        let mut spec = McpServerSpec::default();
        spec.headers
            .insert("Authorization".into(), "Bearer supersecretvalue999".into());
        let cleaned = spec.redacted_error("failed with Bearer supersecretvalue999");
        assert!(!cleaned.contains("supersecretvalue999"));
        assert!(cleaned.contains("[REDACTED]"));
    }
}
