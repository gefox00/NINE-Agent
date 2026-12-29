//! Unified CLI binary (`nine-agent.exe`, v0.2.0) providing:
//!   - `nine-agent tui` (default): Interactive Ratatui coding agent frontend
//!   - `nine-agent web`: Embedded Axum Web Coding Agent IDE (`127.0.0.1:9195`, optional `--mobile-port 9196` dual sync)
//!   - `nine-agent mobile`: Dedicated Smartphone PWA Access Server (`0.0.0.0:9196`, auto token + QR code)
//!   - `nine-agent exec "<prompt>"`: Non-interactive headless execution (Codex-style)
//!   - `nine-agent doctor`: Comprehensive environment, SQLite integrity, MCP, disk & error diagnostics
//!   - `nine-agent tools` / `sessions` / `memory`: Utility commands

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use nine_agent_core::{AgentConfig, AgentRuntime};
use nine_memory::MemoryCreate;
use nine_protocol::{AgentEvent, ApprovalMode, ExecutionMode, TurnRequest};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::EnvFilter;

const LOG_MAX_BYTES: u64 = 5 * 1024 * 1024; // 5 MiB per file
const LOG_KEEP_ROTATIONS: usize = 3;

#[derive(Parser)]
#[command(
    name = "nine-agent",
    version,
    about = "NINE-Agent v0.2.0: Reliable Rust General-Purpose Coding Agent powered by Project NINE-Core"
)]
struct Cli {
    /// Workspace directory (defaults to current working directory)
    #[arg(short = 'w', long, global = true)]
    workspace: Option<PathBuf>,

    /// OpenAI-compatible API base URL (defaults to local NINE-Core)
    #[arg(
        long,
        global = true,
        env = "NINE_AGENT_API_BASE",
        default_value = "http://127.0.0.1:9191/v1"
    )]
    api_base: String,

    /// NINE-Core management API root URL
    #[arg(
        long,
        global = true,
        env = "NINE_CORE_BASE",
        default_value = "http://127.0.0.1:9191"
    )]
    nine_core_base: String,

    /// API key (local NINE-Core accepts any non-empty token)
    #[arg(
        long,
        global = true,
        env = "NINE_AGENT_API_KEY",
        default_value = "nine-local"
    )]
    api_key: String,

    /// Model name
    #[arg(
        short = 'm',
        long,
        global = true,
        env = "NINE_AGENT_MODEL",
        default_value = "Muse-Glimmer-1.5-30B-INT4-Q4_K"
    )]
    model: String,

    /// Use Muse Glimmer 1.5 sampling (temperature 1, top_p 0.95, top_k 64, min_p 0)
    #[arg(long, global = true)]
    muse_sampling: bool,

    /// Set reasoning effort in chat_template_kwargs independently of sampling.
    /// Mirrors NINE-Core's VALID_REASONING_EFFORTS (engine_config.py):
    /// `none`/`off` disable reasoning, `default` defers to the Core profile
    /// default, `low`..`xhigh` set the template reasoning strength.
    #[arg(
        long,
        global = true,
        value_parser = ["default", "none", "off", "low", "medium", "high", "xhigh"]
    )]
    reasoning_effort: Option<String>,

    /// Override completion max_tokens (recommended >= 8192 for --reasoning-effort high|xhigh)
    #[arg(long, global = true, env = "NINE_AGENT_MAX_TOKENS")]
    max_tokens: Option<u32>,

    /// Max tool-call steps per turn (default 240; reaching the cap ends the turn as IncompleteResponse)
    #[arg(long, global = true, env = "NINE_AGENT_MAX_STEPS")]
    max_steps: Option<usize>,

    /// Approval policy: suggest | auto-edit | full-auto
    #[arg(long, global = true, default_value = "auto-edit")]
    mode: String,

    /// Dynamic tool execution mode: auto | chat | coding | research | desktop | maker | maintenance | all_tools
    #[arg(
        long,
        global = true,
        env = "NINE_AGENT_EXEC_MODE",
        default_value = "auto"
    )]
    exec_mode: String,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Launch interactive Ratatui terminal frontend (default)
    Tui,
    /// Launch embedded Axum Web Coding Agent IDE (optionally with synced Smartphone LAN listener)
    Web {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 9195)]
        port: u16,
        /// Bearer/Cookie token required for /api/* and /ws on the primary listener.
        #[arg(long, env = "NINE_AGENT_WEB_TOKEN")]
        token: Option<String>,
        /// Optional smartphone LAN port (e.g. 9196) sharing the live AgentRuntime with token auth + QR
        #[arg(long)]
        mobile_port: Option<u16>,
        /// Bind host for the smartphone listener when --mobile-port is enabled
        #[arg(long, default_value = "0.0.0.0")]
        mobile_host: String,
        /// Token for the smartphone listener (auto-generated if omitted)
        #[arg(long, env = "NINE_AGENT_MOBILE_TOKEN")]
        mobile_token: Option<String>,
    },
    /// Launch dedicated Smartphone PWA Access Server (0.0.0.0:9196, mandatory token auth + QR code)
    Mobile {
        #[arg(long, default_value = "0.0.0.0")]
        host: String,
        #[arg(long, default_value_t = 9196)]
        port: u16,
        /// Access token (auto-generated random 128-bit hex token if omitted)
        #[arg(long, env = "NINE_AGENT_MOBILE_TOKEN")]
        token: Option<String>,
    },
    /// Run a single non-interactive coding agent task (Codex exec style)
    Exec {
        /// Task prompt to execute
        prompt: String,
        /// Output NDJSON protocol events to stdout
        #[arg(long)]
        json: bool,
    },
    /// Comprehensive diagnostics (Backend, SQLite integrity, MCP, Disk, Tools, Recent Errors)
    Doctor,
    /// List all registered agent tools
    Tools,
    /// List saved sessions in workspace SQLite store
    Sessions,
    /// Query or add persistent memories from CLI
    Memory {
        #[arg(long)]
        search: Option<String>,
        #[arg(long)]
        add_title: Option<String>,
        #[arg(long)]
        add_content: Option<String>,
        #[arg(long)]
        pin: bool,
    },
    /// Jane: draft a self-improvement proposal (proposal-only, never applies changes)
    Jane {
        #[command(subcommand)]
        command: JaneCommands,
    },
}

#[derive(Subcommand)]
enum JaneCommands {
    /// Draft a proposal for an issue and write it to .nine-agent/proposals/<id>.md
    Propose {
        /// Issue description to draft a proposal for
        issue: String,
        /// Print the drafted proposal to stdout instead of writing a file
        #[arg(long)]
        dry_run: bool,
    },
    /// Draft a patch for an approved proposal in an isolated git worktree
    Patch {
        /// Path to the proposal markdown file (must have Status: approved)
        proposal: PathBuf,
    },
    /// Record a human approval on a proposal file (writes Status: approved
    /// plus Approved by / Approved at back to the same file)
    Approve {
        /// Path to the proposal markdown file (must be inside .nine-agent/proposals/)
        proposal: PathBuf,
        /// Approver identity (e.g. "az"); recorded verbatim, never inferred
        #[arg(long)]
        by: String,
    },
}

/// Size-capped rotating log writer with automatic secret redaction (never logs tokens/cookies/keys).
#[derive(Clone)]
struct RedactingRotatingWriter {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl RedactingRotatingWriter {
    fn new(path: PathBuf) -> Self {
        if let Some(p) = path.parent() {
            let _ = fs::create_dir_all(p);
        }
        Self {
            path,
            lock: Arc::new(Mutex::new(())),
        }
    }

    fn rotate_if_needed(&self) {
        let Ok(meta) = fs::metadata(&self.path) else {
            return;
        };
        if meta.len() < LOG_MAX_BYTES {
            return;
        }
        for i in (1..LOG_KEEP_ROTATIONS).rev() {
            let from = self.path.with_extension(format!("log.{i}"));
            let to = self.path.with_extension(format!("log.{}", i + 1));
            let _ = fs::rename(&from, &to);
        }
        let first = self.path.with_extension("log.1");
        let _ = fs::rename(&self.path, &first);
    }
}

struct RedactingWriteGuard {
    writer: RedactingRotatingWriter,
}

impl Write for RedactingWriteGuard {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _g = self.writer.lock.lock();
        self.writer.rotate_if_needed();
        let text = String::from_utf8_lossy(buf);
        let safe = redact_secrets(&text);
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.writer.path)
        {
            let _ = f.write_all(safe.as_bytes());
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for RedactingRotatingWriter {
    type Writer = RedactingWriteGuard;
    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriteGuard {
            writer: self.clone(),
        }
    }
}

fn redact_secrets(input: &str) -> String {
    let mut out = input.to_string();
    for marker in [
        "Bearer ",
        "token=",
        "nine_agent_token=",
        "api_key=",
        "Authorization:",
        "Cookie:",
    ] {
        let mut cursor = 0usize;
        while cursor < out.len() {
            let Some(rel_idx) = out[cursor..].find(marker) else {
                break;
            };
            let start = cursor + rel_idx + marker.len();
            let trimmed_start = out[start..]
                .find(|c: char| !c.is_whitespace())
                .map(|o| start + o)
                .unwrap_or(out.len());
            let end = out[trimmed_start..]
                .find(|c: char| {
                    c.is_whitespace() || c == '&' || c == ';' || c == '"' || c == '\'' || c == ','
                })
                .map(|o| trimmed_start + o)
                .unwrap_or(out.len());
            if end > trimmed_start && &out[trimmed_start..end] != "[REDACTED]" {
                out.replace_range(trimmed_start..end, "[REDACTED]");
                cursor = trimmed_start + "[REDACTED]".len();
            } else {
                cursor = end.max(start);
            }
        }
    }
    out
}

fn init_tracing(workspace: &Path) -> PathBuf {
    let log_path = workspace
        .join(".nine-agent")
        .join("logs")
        .join("nine_agent.log");
    let writer = RedactingRotatingWriter::new(log_path.clone());
    let filter = EnvFilter::try_from_env("NINE_AGENT_LOG")
        .unwrap_or_else(|_| EnvFilter::new("info,hyper=warn,reqwest=warn,tungstenite=warn"));
    let _ = tracing_subscriber::fmt()
        .json()
        .with_env_filter(filter)
        .with_writer(writer)
        .try_init();
    log_path
}

fn query_disk_free_gib(path: &Path) -> Option<f64> {
    #[cfg(windows)]
    {
        let drive = path.to_string_lossy().chars().take(2).collect::<String>();
        let ps = format!(
            "$d = Get-PSDrive -Name '{}' -ErrorAction SilentlyContinue; if ($d) {{ [math]::Round($d.Free / 1GB, 2) }}",
            drive.trim_end_matches(':')
        );
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
            .output()
            .ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        s.parse::<f64>().ok()
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

fn read_recent_log_errors(log_path: &Path, max_lines: usize) -> Vec<String> {
    let Ok(raw) = fs::read_to_string(log_path) else {
        return Vec::new();
    };
    raw.lines()
        .rev()
        .filter(|l| l.contains("\"ERROR\"") || l.contains("\"WARN\""))
        .take(max_lines)
        .map(|s| redact_secrets(&s.chars().take(180).collect::<String>()))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

fn build_config(cli: &Cli) -> Result<AgentConfig> {
    let ws = match &cli.workspace {
        Some(p) => p.clone(),
        None => std::env::current_dir()?,
    };
    let mut cfg = AgentConfig::for_workspace(ws);
    cfg.client.api_base = cli.api_base.clone();
    cfg.client.nine_core_base = cli.nine_core_base.clone();
    cfg.client.api_key = cli.api_key.clone();
    cfg.client.model = cli.model.clone();
    if cli.muse_sampling {
        cfg.client.use_muse_sampling();
    }
    if let Some(effort) = &cli.reasoning_effort {
        cfg.client.reasoning_effort.clone_from(effort);
    }
    if let Some(max_toks) = cli.max_tokens {
        cfg.client.max_tokens = max_toks.max(64);
    }
    if let Some(max_steps) = cli.max_steps {
        cfg.max_steps = max_steps.max(1);
    }
    cfg.approval_mode = ApprovalMode::parse(&cli.mode).unwrap_or(ApprovalMode::AutoEdit);
    cfg.execution_mode = ExecutionMode::parse(&cli.exec_mode).unwrap_or(ExecutionMode::Auto);
    Ok(cfg)
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let cfg = build_config(&cli)?;
    let log_path = init_tracing(&cfg.workspace);
    let rt = AgentRuntime::new(cfg)?;

    match cli.command.unwrap_or(Commands::Tui) {
        Commands::Tui => {
            nine_tui::run_tui(rt).await?;
        }
        Commands::Web {
            host,
            port,
            token,
            mobile_port,
            mobile_host,
            mobile_token,
        } => {
            if let Some(mport) = mobile_port {
                nine_web::run_dual_web_server(
                    rt,
                    &host,
                    port,
                    token,
                    &mobile_host,
                    mport,
                    mobile_token,
                )
                .await?;
            } else {
                if host != "127.0.0.1" && host != "localhost" && token.is_none() {
                    eprintln!(
                        "WARNING: binding web server to {host} without --token / NINE_AGENT_WEB_TOKEN. \
                         Anyone on the network can drive this agent. Set a token or use `nine-agent mobile`."
                    );
                }
                nine_web::run_web_server_with_token(rt, &host, port, token).await?;
            }
        }
        Commands::Mobile { host, port, token } => {
            nine_web::run_mobile_server(rt, &host, port, token).await?;
        }
        Commands::Exec { prompt, json } => {
            let mut rx = rt.subscribe();
            let printer = tokio::spawn(async move {
                while let Ok(env) = rx.recv().await {
                    if json {
                        if let Ok(line) = serde_json::to_string(&env) {
                            println!("{line}");
                        }
                    } else {
                        match env.event {
                            AgentEvent::ContentDelta { delta, .. } => {
                                print!("{delta}");
                                let _ = std::io::stdout().flush();
                            }
                            AgentEvent::ToolCallStarted {
                                name, arguments, ..
                            } => {
                                eprintln!("\n[TOOL] {name} {arguments}");
                            }
                            AgentEvent::ToolCallCompleted {
                                name,
                                output,
                                duration_ms,
                                ..
                            } => {
                                let first = output.content.lines().next().unwrap_or("");
                                eprintln!(
                                    "[DONE] {name} ({duration_ms}ms, ok={}): {first}",
                                    output.ok
                                );
                            }
                            AgentEvent::PersistenceFailed {
                                operation, message, ..
                            } => {
                                eprintln!("\n[PERSISTENCE ERROR:{operation}] {message}");
                            }
                            AgentEvent::TurnCompleted { timings, steps, .. } => {
                                let tps_lbl = if timings.timings_present {
                                    format!("{:.1} tok/s", timings.predicted_per_second)
                                } else {
                                    "tok/s N/A".into()
                                };
                                eprintln!(
                                    "\n--- completed in {steps} step(s) | {tps_lbl} | TTFT {:.0}ms ---",
                                    timings.ttft_ms
                                );
                            }
                            AgentEvent::TurnIncomplete {
                                reason,
                                finish_reason,
                                timings,
                                steps,
                                ..
                            } => {
                                let fin = finish_reason.as_deref().unwrap_or("none");
                                let tps_lbl = if timings.timings_present {
                                    format!("{:.1} tok/s", timings.predicted_per_second)
                                } else {
                                    "tok/s N/A".into()
                                };
                                eprintln!(
                                    "\n[INCOMPLETE] {reason} (steps={steps} | finish={fin} | {tps_lbl} | TTFT {:.0}ms)",
                                    timings.ttft_ms
                                );
                            }
                            AgentEvent::TurnCancelled { reason, .. } => {
                                eprintln!("\n[CANCELLED] {reason}");
                            }
                            AgentEvent::Error { message, .. } => {
                                eprintln!("\n[ERROR] {message}");
                            }
                            _ => {}
                        }
                    }
                }
            });
            let sid = rt.session_id().await;
            let res = rt.run_turn_request(TurnRequest::new(sid, prompt)).await;
            let _ = rt.tool_ctx.browser.close().await;
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
            printer.abort();
            res?;
        }
        Commands::Doctor => {
            let tel = rt.fetch_telemetry().await;
            let caps = rt.backend_capabilities().await;
            let chromium = nine_tools::browser_tools::find_chromium_binary();
            let git_ok = std::process::Command::new("git")
                .arg("--version")
                .output()
                .is_ok();
            let db_health = rt.tool_ctx.store.integrity_check();
            let mcp_status = rt.tool_ctx.mcp.load_config_checked();
            let free_gib = query_disk_free_gib(&rt.config.workspace);

            println!(
                "=== NINE-Agent v{} Environment Doctor ===",
                env!("CARGO_PKG_VERSION")
            );
            println!("Workspace       : {}", rt.config.workspace.display());
            println!(
                "Disk Free Space : {}",
                free_gib
                    .map(|g| format!("{g:.2} GiB"))
                    .unwrap_or_else(|| "unknown".into())
            );
            println!(
                "Policy Config   : approval={}, exec_mode={}, max_steps={}",
                rt.approval_mode().await.as_str(),
                rt.execution_mode().await.as_str(),
                rt.config.max_steps
            );
            println!("Log File        : {}", log_path.display());
            match db_health {
                Ok(h) => {
                    println!(
                        "SQLite Health   : ok={} ({}) | schema=v{} | memories={} sessions={} archived={} backups={} interrupted={}",
                        h.integrity_ok,
                        h.integrity_detail,
                        h.schema_version,
                        h.memory_count,
                        h.session_count,
                        h.archived_message_count,
                        h.backup_count,
                        h.interrupted_turn_count
                    );
                }
                Err(e) => println!("SQLite Health   : ERROR ({e})"),
            }
            match mcp_status {
                Ok(cfg) => println!(
                    "MCP Config      : OK ({} server(s): {})",
                    cfg.servers.len(),
                    if cfg.servers.is_empty() {
                        "none".into()
                    } else {
                        cfg.servers.keys().cloned().collect::<Vec<_>>().join(", ")
                    }
                ),
                Err(e) => println!("MCP Config      : ERROR ({e})"),
            }
            println!("Registered Tools: {}", rt.registry.names().len());
            println!("Git available   : {git_ok}");
            println!(
                "CDP Browser     : {}",
                chromium
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "NOT FOUND".into())
            );
            println!(
                "Backend Caps    : name={}, max_ctx={}, dflash={}, prefix_cache={}, profile_switch={}, parallel={}",
                caps.backend_name,
                caps.max_context_tokens,
                caps.supports_dflash,
                caps.supports_prefix_cache,
                caps.supports_profile_switching,
                caps.max_concurrent_requests
            );
            println!(
                "NINE-Core API   : {} (connected={}, state={}, profile={}, model={}, ctx={})",
                rt.config.client.nine_core_base,
                tel.connected,
                tel.state,
                tel.profile,
                tel.model_name,
                tel.ctx
            );
            if tel.connected {
                println!(
                    "  GPU 0 VRAM    : {:.0}/{:.0} MiB ({:.0}°C, {:.0}% util)",
                    tel.gpu0_vram_used_mib,
                    tel.gpu0_vram_total_mib,
                    tel.gpu0_temp_c,
                    tel.gpu0_util_pct
                );
                println!(
                    "  GPU 1 VRAM    : {:.0}/{:.0} MiB ({:.0}°C, {:.0}% util)",
                    tel.gpu1_vram_used_mib,
                    tel.gpu1_vram_total_mib,
                    tel.gpu1_temp_c,
                    tel.gpu1_util_pct
                );
                if !tel.dflash_advice.is_empty() {
                    println!("  DFlash Advice : {}", tel.dflash_advice);
                }
            }
            if !rt.recovered_interrupted.is_empty() {
                println!(
                    "Interrupted Runs: {} previously interrupted turn(s) marked Interrupted (not auto-replayed)",
                    rt.recovered_interrupted.len()
                );
            }
            let recent_errs = read_recent_log_errors(&log_path, 5);
            if recent_errs.is_empty() {
                println!("Recent Errors   : none");
            } else {
                println!("Recent Errors ({}):", recent_errs.len());
                for line in recent_errs {
                    println!("  {line}");
                }
            }
        }
        Commands::Tools => {
            for def in rt.registry.definitions() {
                let cat = rt
                    .registry
                    .get(&def.function.name)
                    .map(|t| t.category().as_str())
                    .unwrap_or("core");
                println!(
                    "{:<26} [{:<10}] {}",
                    def.function.name, cat, def.function.description
                );
            }
        }
        Commands::Sessions => {
            for s in rt.list_sessions().await? {
                println!(
                    "{} | {:>3} msgs | {:<11} | {} | {}",
                    s.id,
                    s.message_count,
                    s.turn_state.as_str(),
                    s.updated_at,
                    s.title
                );
            }
        }
        Commands::Memory {
            search,
            add_title,
            add_content,
            pin,
        } => {
            if let (Some(t), Some(c)) = (add_title, add_content) {
                let mut req = MemoryCreate::new(&rt.tool_ctx.memory_scope, "fact", &t, &c);
                req.importance = 7;
                req.pinned = pin;
                req.source = "cli".into();
                let m = rt.tool_ctx.store.memory_store(req)?;
                println!("Stored memory #{}: {}", m.id, m.title);
            } else {
                let items = match search {
                    Some(q) => rt.tool_ctx.store.memory_search(
                        &q,
                        Some(&rt.tool_ctx.memory_scope),
                        None,
                        20,
                    )?,
                    None => rt
                        .tool_ctx
                        .store
                        .memory_list(Some(&rt.tool_ctx.memory_scope), 30)?,
                };
                for m in items {
                    println!(
                        "#{} [{}|{}|src={}]{} {}: {}",
                        m.id,
                        m.scope,
                        m.category,
                        m.source,
                        if m.pinned { " [PIN]" } else { "" },
                        m.title,
                        m.content
                    );
                }
            }
        }
        Commands::Jane { command } => match command {
            JaneCommands::Propose { issue, dry_run } => {
                let jane = nine_agent_core::Jane::new(rt.backend.clone());
                let result = jane
                    .draft_proposal(&issue, tokio_util::sync::CancellationToken::new())
                    .await?;
                let proposal = nine_agent_core::Proposal::from_markdown(&result.content)?;
                if dry_run {
                    print!("{}", proposal.to_markdown());
                } else {
                    let path = jane.write_proposal(&rt.config.workspace, &proposal)?;
                    println!("Proposal written: {}", path.display());
                }
            }
            JaneCommands::Patch { proposal } => {
                let proposal = resolve_proposal_path(&rt.config.workspace, &proposal)?;
                let markdown = fs::read_to_string(&proposal)?;
                let parsed = nine_agent_core::Proposal::from_markdown(&markdown)?;
                let jane = nine_agent_core::Jane::new(rt.backend.clone());
                let diff = jane
                    .draft_patch_in_worktree(
                        &rt.config.workspace,
                        &parsed,
                        tokio_util::sync::CancellationToken::new(),
                    )
                    .await?;
                println!("Patch drafted in isolated worktree: {}", diff.display());
                println!(
                    "Worktree: {} (remove with: git -C {} worktree remove --force {})",
                    diff.parent()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default(),
                    rt.config.workspace.display(),
                    diff.parent()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default()
                );
            }
            JaneCommands::Approve { proposal, by } => {
                let path = resolve_proposal_path(&rt.config.workspace, &proposal)?;
                let markdown = fs::read_to_string(&path)?;
                let mut parsed = nine_agent_core::Proposal::from_markdown(&markdown)?;
                let approved_at = chrono::Utc::now().to_rfc3339();
                parsed.approve(&by, &approved_at)?;
                fs::write(&path, parsed.to_markdown())?;
                println!(
                    "Proposal {} approved by {} at {}",
                    parsed.id, parsed.approved_by, parsed.approved_at
                );
            }
        },
    }
    Ok(())
}

/// Resolve a `jane patch` proposal path, rejecting anything outside the
/// workspace or outside `.nine-agent/proposals/` (J-M1-05). Symlinks are
/// resolved via `canonicalize` so a planted link cannot escape the tree.
fn resolve_proposal_path(workspace: &Path, proposal: &Path) -> anyhow::Result<PathBuf> {
    let canonical = proposal.canonicalize().with_context(|| {
        format!(
            "proposal file not found or unreadable: {}",
            proposal.display()
        )
    })?;
    let allowed = workspace
        .join(".nine-agent")
        .join("proposals")
        .canonicalize()
        .with_context(|| "proposal directory .nine-agent/proposals is missing")?;
    if !canonical.starts_with(&allowed) {
        anyhow::bail!(
            "proposal path must be inside .nine-agent/proposals/: {}",
            proposal.display()
        );
    }
    if canonical.extension().and_then(|e| e.to_str()) != Some("md") {
        anyhow::bail!("proposal path must be a .md file: {}", proposal.display());
    }
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_proposal_path_accepts_only_proposals_dir_md() {
        let root = std::env::temp_dir().join(format!("nine-jane-test-{}", std::process::id()));
        let proposals = root.join(".nine-agent").join("proposals");
        std::fs::create_dir_all(&proposals).unwrap();
        let good = proposals.join("p1.md");
        std::fs::write(&good, "# Proposal\n").unwrap();
        let outside = root.join("secret.md");
        std::fs::write(&outside, "nope").unwrap();
        let txt = proposals.join("p2.txt");
        std::fs::write(&txt, "nope").unwrap();

        assert!(resolve_proposal_path(&root, &good).is_ok());
        assert!(resolve_proposal_path(&root, &outside).is_err());
        assert!(resolve_proposal_path(&root, &txt).is_err());
        assert!(resolve_proposal_path(&root, &proposals.join("missing.md")).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sampling_and_effort_are_independent() {
        let parse = |args: &[&str]| {
            build_config(&Cli::try_parse_from(args).unwrap())
                .unwrap()
                .client
        };
        let default = parse(&["nine-agent", "web"]);
        assert_eq!(default.temperature, 0.15);
        assert_eq!(default.reasoning_effort, "low");
        let sampling = parse(&["nine-agent", "web", "--muse-sampling"]);
        assert_eq!(sampling.temperature, 1.0);
        assert_eq!(sampling.min_p, Some(0.0));
        assert_eq!(sampling.reasoning_effort, "low");
        let effort = parse(&[
            "nine-agent",
            "--reasoning-effort",
            "xhigh",
            "--max-tokens",
            "8192",
            "web",
        ]);
        assert_eq!(effort.temperature, default.temperature);
        assert_eq!(effort.reasoning_effort, "xhigh");
        assert_eq!(effort.max_tokens, 8192);
        assert!(Cli::try_parse_from(["nine-agent", "--reasoning-effort", "max", "web"]).is_err());
        // Core-valid aliases (engine_config.py VALID_REASONING_EFFORTS) must be accepted
        // and forwarded verbatim; unknown values stay rejected.
        for value in ["default", "none", "off", "low", "medium", "high", "xhigh"] {
            let cfg = parse(&["nine-agent", "--reasoning-effort", value, "web"]);
            assert_eq!(
                cfg.reasoning_effort, value,
                "effort {value} must be forwarded verbatim"
            );
        }
        assert!(Cli::try_parse_from(["nine-agent", "--reasoning-effort", "ultra", "web"]).is_err());
    }

    #[test]
    fn test_log_secret_redaction() {
        let s = "req Authorization: Bearer supersecrettoken12345 url=/m?token=abc999xyz&token=secondtok777 Cookie: sid=xyz987 nine_agent_token=mysecret";
        let r = redact_secrets(s);
        assert!(!r.contains("supersecrettoken12345"));
        assert!(!r.contains("abc999xyz"));
        assert!(!r.contains("secondtok777"));
        assert!(!r.contains("xyz987"));
        assert!(!r.contains("mysecret"));
        assert!(r.contains("[REDACTED]"));
    }
}
