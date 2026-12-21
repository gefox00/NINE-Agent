//! Lightweight JSON-RPC 2.0 stdio Model Context Protocol (MCP) Client.
//! Reads server definitions from `<workspace>/.nine-agent/mcp.json`.

use crate::{AgentTool, ToolContext};
use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use nine_protocol::{SideEffectClass, ToolCategory, ToolOutput, ToolRisk};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpConfigFile {
    #[serde(default)]
    pub servers: BTreeMap<String, McpServerSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerSpec {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

struct McpConn {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl McpConn {
    async fn rpc(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let mut line = serde_json::to_string(&msg)?;
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).await?;
        self.stdin.flush().await?;

        let mut buf = String::new();
        for _ in 0..32 {
            buf.clear();
            let n = tokio::time::timeout(
                std::time::Duration::from_secs(15),
                self.stdout.read_line(&mut buf),
            )
            .await
            .map_err(|_| anyhow!("MCP RPC timeout for {method}"))??;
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
}

#[derive(Clone, Default)]
pub struct McpManager {
    config_path: Option<PathBuf>,
    conns: Arc<Mutex<BTreeMap<String, McpConn>>>,
}

impl McpManager {
    pub fn for_workspace(workspace: &Path) -> Self {
        Self {
            config_path: Some(workspace.join(".nine-agent").join("mcp.json")),
            conns: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    pub fn load_config_checked(&self) -> Result<McpConfigFile> {
        let Some(p) = &self.config_path else {
            return Ok(McpConfigFile {
                servers: BTreeMap::new(),
            });
        };
        if !p.exists() {
            return Ok(McpConfigFile {
                servers: BTreeMap::new(),
            });
        }
        let raw = std::fs::read_to_string(p)
            .with_context(|| format!("Failed to read MCP config at {}", p.display()))?;
        let cfg = serde_json::from_str::<McpConfigFile>(&raw)
            .with_context(|| format!("Invalid JSON in MCP config at {}", p.display()))?;
        Ok(cfg)
    }

    pub fn load_config(&self) -> McpConfigFile {
        self.load_config_checked().unwrap_or(McpConfigFile {
            servers: BTreeMap::new(),
        })
    }

    async fn get_or_connect(&self, server_name: &str) -> Result<Value> {
        let cfg = self.load_config_checked()?;
        let spec = cfg
            .servers
            .get(server_name)
            .ok_or_else(|| {
                anyhow!("MCP server '{server_name}' not configured in .nine-agent/mcp.json")
            })?
            .clone();

        let mut guard = self.conns.lock().await;
        if !guard.contains_key(server_name) {
            let mut cmd = Command::new(&spec.command);
            cmd.args(&spec.args)
                .envs(&spec.env)
                .kill_on_drop(true)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null());
            let mut child = cmd
                .spawn()
                .with_context(|| format!("Failed to launch MCP server '{server_name}'"))?;
            let stdin = child.stdin.take().ok_or_else(|| anyhow!("No MCP stdin"))?;
            let stdout = BufReader::new(
                child
                    .stdout
                    .take()
                    .ok_or_else(|| anyhow!("No MCP stdout"))?,
            );
            let mut conn = McpConn {
                _child: child,
                stdin,
                stdout,
                next_id: 0,
            };
            let _ = conn
                .rpc(
                    "initialize",
                    json!({
                        "protocolVersion": "2024-11-05",
                        "capabilities": {},
                        "clientInfo": { "name": "nine-agent", "version": "0.2.0" }
                    }),
                )
                .await?;
            guard.insert(server_name.to_string(), conn);
        }
        Ok(json!("connected"))
    }

    pub async fn list_tools(&self, server_name: &str) -> Result<Value> {
        self.get_or_connect(server_name).await?;
        let mut guard = self.conns.lock().await;
        let conn = guard
            .get_mut(server_name)
            .ok_or_else(|| anyhow!("MCP connection '{server_name}' closed unexpectedly"))?;
        conn.rpc("tools/list", json!({})).await
    }

    pub async fn call_tool(
        &self,
        server_name: &str,
        tool_name: &str,
        arguments: Value,
    ) -> Result<Value> {
        self.get_or_connect(server_name).await?;
        let mut guard = self.conns.lock().await;
        let conn = guard
            .get_mut(server_name)
            .ok_or_else(|| anyhow!("MCP connection '{server_name}' closed unexpectedly"))?;
        conn.rpc(
            "tools/call",
            json!({ "name": tool_name, "arguments": arguments }),
        )
        .await
    }
}

pub struct McpListToolsTool;
#[async_trait]
impl AgentTool for McpListToolsTool {
    fn name(&self) -> &str {
        "mcp_list_tools"
    }
    fn description(&self) -> &str {
        "List configured MCP servers (from .nine-agent/mcp.json) or tools exposed by a specific MCP server."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Mcp
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "server": { "type": "string", "description": "Optional MCP server name; omit to list configured servers" } }
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        if let Some(srv) = args
            .get("server")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            let res = ctx.mcp.list_tools(srv).await?;
            return Ok(ToolOutput::ok(serde_json::to_string_pretty(&res)?));
        }
        let cfg = ctx.mcp.load_config();
        if cfg.servers.is_empty() {
            return Ok(ToolOutput::ok(
                "No MCP servers configured. Add servers to <workspace>/.nine-agent/mcp.json.",
            ));
        }
        let names: Vec<String> = cfg.servers.keys().cloned().collect();
        Ok(ToolOutput::ok(format!(
            "Configured MCP servers: {}",
            names.join(", ")
        )))
    }
}

pub struct McpCallTool;
#[async_trait]
impl AgentTool for McpCallTool {
    fn name(&self) -> &str {
        "mcp_call_tool"
    }
    fn description(&self) -> &str {
        "Invoke a tool on a configured stdio MCP server."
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
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "server": { "type": "string" },
                "tool": { "type": "string" },
                "arguments": { "type": "object" }
            },
            "required": ["server", "tool"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let srv = args
            .get("server")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'server'"))?;
        let tool = args
            .get("tool")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'tool'"))?;
        let targs = args.get("arguments").cloned().unwrap_or_else(|| json!({}));
        let res = ctx.mcp.call_tool(srv, tool, targs).await?;
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&res)?))
    }
}
