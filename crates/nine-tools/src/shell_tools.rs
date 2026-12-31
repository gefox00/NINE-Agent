//! Terminal command execution tool with timeout, output cap, cancellation support,
//! `.kill_on_drop(true)` orphan-process protection, and destructive command guardrails.

use crate::{AgentTool, ToolContext};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use nine_protocol::{SideEffectClass, ToolCategory, ToolOutput, ToolRisk};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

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
        "Execute a PowerShell command inside the workspace with timeout, cancellation, and captured stdout/stderr."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::SystemAction
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Shell
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::ProcessExec
    }
    fn cancellable(&self) -> bool {
        true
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
        self.execute_cancellable(args, ctx, CancellationToken::new())
            .await
    }

    async fn execute_cancellable(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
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

        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", cmd_str])
            .current_dir(&cwd)
            .kill_on_drop(true)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return Ok(ToolOutput::err(format!("Failed to spawn PowerShell: {e}"))),
        };
        // Drain pipes concurrently so a chatty child cannot deadlock on a
        // full pipe buffer while we wait on the child handle.
        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();
        let stdout_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(mut p) = stdout_pipe.take() {
                use tokio::io::AsyncReadExt;
                let _ = p.read_to_end(&mut buf).await;
            }
            buf
        });
        let stderr_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(mut p) = stderr_pipe.take() {
                use tokio::io::AsyncReadExt;
                let _ = p.read_to_end(&mut buf).await;
            }
            buf
        });

        let status = tokio::select! {
            _ = cancel.cancelled() => {
                // W1: reap the whole tree BEFORE the child is dropped.
                // kill_on_drop(true) only kills the PowerShell parent;
                // grandchildren (cargo, npm, ...) would otherwise orphan.
                let outcome = crate::proc_tree::reap_child_tree(&mut child).await;
                if !outcome.is_tree_reaped() {
                    tracing::warn!(?outcome, "shell cancel: process tree may still be alive");
                }
                let _ = crate::proc_tree::await_drain_bounded(stdout_task, 3).await;
                let _ = crate::proc_tree::await_drain_bounded(stderr_task, 3).await;
                return Ok(ToolOutput::err("Command cancelled by user."));
            }
            res = tokio::time::timeout(Duration::from_secs(timeout_secs), child.wait()) => {
                match res {
                    Ok(Ok(s)) => s,
                    Ok(Err(e)) => {
                        let _ = crate::proc_tree::await_drain_bounded(stdout_task, 3).await;
                        let _ = crate::proc_tree::await_drain_bounded(stderr_task, 3).await;
                        return Ok(ToolOutput::err(format!("PowerShell wait error: {e}")));
                    }
                    Err(_) => {
                        // Timeout: child handle is still owned here.
                        // Reap the tree before returning (and before drop).
                        let outcome = crate::proc_tree::reap_child_tree(&mut child).await;
                        if !outcome.is_tree_reaped() {
                            tracing::warn!(?outcome, "shell timeout: process tree may still be alive");
                        }
                        let _ = crate::proc_tree::await_drain_bounded(stdout_task, 3).await;
                        let _ = crate::proc_tree::await_drain_bounded(stderr_task, 3).await;
                        return Ok(ToolOutput::err(format!("Command timed out after {timeout_secs}s (process tree terminated)")));
                    }
                }
            }
        };
        let stdout = stdout_task.await.unwrap_or_default();
        let stderr = stderr_task.await.unwrap_or_default();
        let output = std::process::Output {
            status,
            stdout,
            stderr,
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
