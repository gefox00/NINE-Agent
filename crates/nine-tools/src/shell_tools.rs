//! Terminal command execution tool with timeout, output cap, and destructive command guardrails.

use crate::{AgentTool, ToolContext};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use nine_protocol::{ToolOutput, ToolRisk};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::process::Command;

const DENY_PATTERNS: &[&str] = &[
    "format c:",
    "format d:",
    "rm -rf /",
    "remove-item -recurse -force c:\\",
    "del /f /s /q c:\\",
    "shutdown /s",
    "bcdedit",
    "diskpart",
    "reg delete hklm",
];

pub struct RunCommandTool;

#[async_trait]
impl AgentTool for RunCommandTool {
    fn name(&self) -> &str {
        "run_command"
    }
    fn description(&self) -> &str {
        "Execute a PowerShell command inside the workspace with timeout and captured stdout/stderr."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::SystemAction
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "PowerShell command to run" },
                "cwd": { "type": "string", "description": "Optional working directory relative to workspace" },
                "timeout_secs": { "type": "integer", "description": "Timeout in seconds (default 60, max 300)" }
            },
            "required": ["command"]
        })
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let cmd_str = args
            .get("command")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'command'"))?;
        let low = cmd_str.to_ascii_lowercase();
        for pat in DENY_PATTERNS {
            if low.contains(pat) {
                return Ok(ToolOutput::err(format!(
                    "Blocked potentially destructive command matching guardrail '{pat}'."
                )));
            }
        }

        let cwd = match args.get("cwd").and_then(|v| v.as_str()) {
            Some(c) if !c.trim().is_empty() => ctx.resolve_path(c, false)?,
            _ => ctx.workspace.clone(),
        };
        let timeout_secs = args
            .get("timeout_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(60)
            .clamp(1, 300);

        let fut = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", cmd_str])
            .current_dir(&cwd)
            .output();

        let output = match tokio::time::timeout(Duration::from_secs(timeout_secs), fut).await {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => return Ok(ToolOutput::err(format!("Failed to spawn PowerShell: {e}"))),
            Err(_) => {
                return Ok(ToolOutput::err(format!(
                    "Command timed out after {timeout_secs}s"
                )))
            }
        };

        let code = output.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let mut text = format!("exit_code: {code}\n");
        if !stdout.trim().is_empty() {
            text.push_str("--- stdout ---\n");
            text.push_str(&stdout);
            if !text.ends_with('\n') {
                text.push('\n');
            }
        }
        if !stderr.trim().is_empty() {
            text.push_str("--- stderr ---\n");
            text.push_str(&stderr);
        }
        let clipped: String = text.chars().take(24_000).collect();
        let mut res = if output.status.success() {
            ToolOutput::ok(clipped)
        } else {
            ToolOutput::err(clipped)
        };
        res.metadata = Some(json!({ "exit_code": code, "cwd": cwd.to_string_lossy() }));
        Ok(res)
    }
}
