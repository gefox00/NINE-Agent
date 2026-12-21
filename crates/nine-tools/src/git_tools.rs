//! Native Git inspection tools (`git_status`, `git_diff`, `git_log`) with timeouts & cancellation.

use crate::{AgentTool, ToolContext};
use anyhow::Result;
use async_trait::async_trait;
use nine_protocol::{ToolCategory, ToolOutput, ToolRisk};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

async fn run_git(
    ws: &std::path::Path,
    args: &[&str],
    cancel: CancellationToken,
) -> Result<ToolOutput> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(ws)
        .kill_on_drop(true)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = cmd.spawn()?;
    let out = tokio::select! {
        _ = cancel.cancelled() => return Ok(ToolOutput::err("Git command cancelled.")),
        res = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output()) => {
            match res {
                Ok(Ok(o)) => o,
                Ok(Err(e)) => return Ok(ToolOutput::err(format!("git failed: {e}"))),
                Err(_) => return Ok(ToolOutput::err("git command timed out after 30s")),
            }
        }
    };
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let combined = if stderr.trim().is_empty() {
        stdout
    } else if stdout.trim().is_empty() {
        stderr
    } else {
        format!("{stdout}\n{stderr}")
    };
    let clipped: String = combined.chars().take(32_000).collect();
    if out.status.success() {
        Ok(ToolOutput::ok(if clipped.trim().is_empty() {
            "(clean)".to_string()
        } else {
            clipped
        }))
    } else {
        Ok(ToolOutput::err(clipped))
    }
}

pub struct GitStatusTool;
#[async_trait]
impl AgentTool for GitStatusTool {
    fn name(&self) -> &str {
        "git_status"
    }
    fn description(&self) -> &str {
        "Show concise git status of the workspace."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Git
    }
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }
    async fn execute(&self, _args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        run_git(
            &ctx.workspace,
            &["status", "--short", "--branch"],
            CancellationToken::new(),
        )
        .await
    }
    async fn execute_cancellable(
        &self,
        _args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        run_git(&ctx.workspace, &["status", "--short", "--branch"], cancel).await
    }
}

pub struct GitDiffTool;
#[async_trait]
impl AgentTool for GitDiffTool {
    fn name(&self) -> &str {
        "git_diff"
    }
    fn description(&self) -> &str {
        "Show git diff for unstaged or staged workspace changes."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Git
    }
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "staged": { "type": "boolean", "description": "If true, show staged diff (--cached)" },
                "path": { "type": "string", "description": "Optional specific file path" }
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
        let staged = args
            .get("staged")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let path = args.get("path").and_then(|v| v.as_str());
        let mut gargs = vec!["diff"];
        if staged {
            gargs.push("--cached");
        }
        if let Some(p) = path {
            gargs.push("--");
            gargs.push(p);
        }
        let mut res = run_git(&ctx.workspace, &gargs, cancel).await?;
        if res.ok && res.content != "(clean)" {
            res.diff = Some(res.content.clone());
        }
        Ok(res)
    }
}

pub struct GitLogTool;
#[async_trait]
impl AgentTool for GitLogTool {
    fn name(&self) -> &str {
        "git_log"
    }
    fn description(&self) -> &str {
        "Show recent git commits in the workspace."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Git
    }
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "limit": { "type": "integer", "description": "Number of commits (default 15)" }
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
        let lim = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(15)
            .clamp(1, 50);
        let n_arg = format!("-n{lim}");
        run_git(
            &ctx.workspace,
            &["log", &n_arg, "--oneline", "--decorate"],
            cancel,
        )
        .await
    }
}
