//! Unified CLI binary (`nine-agent.exe`) providing:
//!   - `nine-agent tui` (default): Interactive Ratatui coding agent frontend
//!   - `nine-agent web`: Embedded Axum Web Coding Agent IDE (`127.0.0.1:9195`, optional `--mobile-port 9196` dual sync)
//!   - `nine-agent mobile`: Dedicated Smartphone PWA Access Server (`0.0.0.0:9196`, auto token + QR code)
//!   - `nine-agent exec "<prompt>"`: Non-interactive headless execution (Codex-style)
//!   - `nine-agent doctor`: Environment diagnostics (NINE-Core, Chrome/Edge CDP, Git, Win32, SQLite)
//!   - `nine-agent tools` / `sessions` / `memory`: Utility commands

use anyhow::Result;
use clap::{Parser, Subcommand};
use nine_agent_core::{AgentConfig, AgentRuntime};
use nine_protocol::{AgentEvent, ApprovalMode};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "nine-agent",
    version,
    about = "NINE-Agent: Rust General-Purpose Coding Agent powered by Project NINE-Core"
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

    /// Approval policy: suggest | auto-edit | full-auto
    #[arg(long, global = true, default_value = "auto-edit")]
    mode: String,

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
        /// Falls back to NINE_AGENT_WEB_TOKEN env var.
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
    /// Inspect environment readiness (NINE-Core, Chrome/Edge CDP, Git, Win32, Tools)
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
    cfg.approval_mode = ApprovalMode::parse(&cli.mode).unwrap_or(ApprovalMode::AutoEdit);
    Ok(cfg)
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let cfg = build_config(&cli)?;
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
                while let Ok(ev) = rx.recv().await {
                    if json {
                        if let Ok(line) = serde_json::to_string(&ev) {
                            println!("{line}");
                        }
                    } else {
                        match ev {
                            AgentEvent::ContentDelta { delta, .. } => {
                                use std::io::Write;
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
                            AgentEvent::TurnCompleted { timings, steps, .. } => {
                                eprintln!(
                                    "\n--- completed in {steps} step(s) | {:.1} tok/s | TTFT {:.0}ms ---",
                                    timings.predicted_per_second, timings.ttft_ms
                                );
                            }
                            AgentEvent::Error { message, .. } => {
                                eprintln!("\n[ERROR] {message}");
                            }
                            _ => {}
                        }
                    }
                }
            });
            let res = rt.run_turn(&prompt).await;
            let _ = rt.tool_ctx.browser.close().await;
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
            printer.abort();
            res?;
        }
        Commands::Doctor => {
            let tel = rt.fetch_telemetry().await;
            let chromium = nine_tools::browser_tools::find_chromium_binary();
            let git_ok = std::process::Command::new("git")
                .arg("--version")
                .output()
                .is_ok();
            println!("=== NINE-Agent Environment Doctor ===");
            println!("Workspace      : {}", rt.config.workspace.display());
            println!("SQLite DB      : {}", rt.tool_ctx.store.db_path().display());
            println!("Registered Tools: {}", rt.registry.names().len());
            println!("Git available  : {}", git_ok);
            println!(
                "CDP Browser    : {}",
                chromium
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "NOT FOUND".into())
            );
            println!(
                "NINE-Core API  : {} (connected={}, state={}, profile={}, model={})",
                rt.config.client.nine_core_base,
                tel.connected,
                tel.state,
                tel.profile,
                tel.model_name
            );
            if tel.connected {
                println!(
                    "  GPU 0 VRAM   : {:.0}/{:.0} MiB ({:.0}°C)",
                    tel.gpu0_vram_used_mib, tel.gpu0_vram_total_mib, tel.gpu0_temp_c
                );
                println!(
                    "  GPU 1 VRAM   : {:.0}/{:.0} MiB ({:.0}°C)",
                    tel.gpu1_vram_used_mib, tel.gpu1_vram_total_mib, tel.gpu1_temp_c
                );
            }
        }
        Commands::Tools => {
            for def in rt.registry.definitions() {
                println!("{:<26} {}", def.function.name, def.function.description);
            }
        }
        Commands::Sessions => {
            for s in rt.list_sessions().await? {
                println!(
                    "{} | {:>3} msgs | {} | {}",
                    s.id, s.message_count, s.updated_at, s.title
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
                let m = rt.tool_ctx.store.memory_store(
                    &rt.tool_ctx.memory_scope,
                    "fact",
                    &t,
                    &c,
                    &[],
                    7,
                    pin,
                )?;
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
                        "#{} [{}|{}]{} {}: {}",
                        m.id,
                        m.scope,
                        m.category,
                        if m.pinned { " [PIN]" } else { "" },
                        m.title,
                        m.content
                    );
                }
            }
        }
    }
    Ok(())
}
