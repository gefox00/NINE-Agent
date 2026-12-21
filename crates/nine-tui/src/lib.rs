//! Interactive Ratatui Terminal Frontend for NINE-Agent (inspired by `codex-rs/tui` & OpenCode).

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::ExecutableCommand;
use nine_agent_core::AgentRuntime;
use nine_protocol::{AgentEvent, ApprovalDecision, NineCoreTelemetry, ToolRisk};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use ratatui::Terminal;
use std::io::stdout;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct PendingApproval {
    request_id: String,
    tool_name: String,
    arguments: String,
    risk: ToolRisk,
}

struct TuiState {
    lines: Vec<Line<'static>>,
    input: String,
    scroll: u16,
    busy: bool,
    streaming_buf: String,
    reasoning_buf: String,
    telemetry: NineCoreTelemetry,
    pending_approval: Option<PendingApproval>,
    last_tps: f64,
    est_tokens: usize,
    show_sidebar: bool,
}

impl TuiState {
    fn new(ws: &str) -> Self {
        let mut s = Self {
            lines: Vec::new(),
            input: String::new(),
            scroll: 0,
            busy: false,
            streaming_buf: String::new(),
            reasoning_buf: String::new(),
            telemetry: NineCoreTelemetry::default(),
            pending_approval: None,
            last_tps: 0.0,
            est_tokens: 800,
            show_sidebar: true,
        };
        s.push_info(format!(
            "NINE-Agent Rust Coding Agent ready | workspace: {ws}"
        ));
        s.push_info("Commands: /help  /mode <suggest|auto-edit|full-auto>  /profile <CODING|BALANCED>  /undo  /diff  /memory  /compact  /quit".into());
        s
    }

    fn push_info(&mut self, msg: String) {
        for l in msg.lines() {
            self.lines.push(Line::from(Span::styled(
                format!("ℹ {l}"),
                Style::default().fg(Color::Cyan),
            )));
        }
    }

    fn push_error(&mut self, msg: String) {
        for l in msg.lines() {
            self.lines.push(Line::from(Span::styled(
                format!("✖ {l}"),
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            )));
        }
    }

    fn flush_stream_buffers(&mut self) {
        if !self.reasoning_buf.trim().is_empty() {
            let preview: String = self.reasoning_buf.trim().chars().take(260).collect();
            self.lines.push(Line::from(Span::styled(
                format!("💭 {}", preview.replace('\n', " ")),
                Style::default()
                    .fg(Color::DarkGray)
                    .add_modifier(Modifier::ITALIC),
            )));
            self.reasoning_buf.clear();
        }
        if !self.streaming_buf.is_empty() {
            let text = std::mem::take(&mut self.streaming_buf);
            for l in text.lines() {
                self.lines.push(Line::from(Span::raw(l.to_string())));
            }
        }
    }

    fn handle_event(&mut self, ev: AgentEvent) {
        match ev {
            AgentEvent::TurnStarted { user_input, .. } => {
                self.busy = true;
                self.lines.push(Line::from(""));
                self.lines.push(Line::from(vec![
                    Span::styled(
                        "▶ YOU: ",
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(user_input, Style::default().fg(Color::White)),
                ]));
            }
            AgentEvent::ReasoningDelta { delta, .. } => {
                self.reasoning_buf.push_str(&delta);
            }
            AgentEvent::ContentDelta { delta, .. } => {
                self.streaming_buf.push_str(&delta);
            }
            AgentEvent::ToolCallStarted {
                name,
                arguments,
                risk,
                ..
            } => {
                self.flush_stream_buffers();
                let preview: String = arguments.chars().take(120).collect();
                self.lines.push(Line::from(vec![
                    Span::styled(
                        format!("⚙ TOOL [{risk:?}] {name}: "),
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(preview, Style::default().fg(Color::Gray)),
                ]));
            }
            AgentEvent::ApprovalRequired {
                request_id,
                tool_name,
                arguments,
                risk,
                ..
            } => {
                self.pending_approval = Some(PendingApproval {
                    request_id,
                    tool_name,
                    arguments,
                    risk,
                });
            }
            AgentEvent::ToolCallCompleted {
                name,
                output,
                duration_ms,
                ..
            } => {
                self.pending_approval = None;
                let badge = if output.ok { "✔" } else { "✖" };
                let color = if output.ok { Color::Green } else { Color::Red };
                let first_line = output
                    .content
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(120)
                    .collect::<String>();
                self.lines.push(Line::from(Span::styled(
                    format!("  {badge} {name} ({duration_ms}ms): {first_line}"),
                    Style::default().fg(color),
                )));
                if let Some(diff) = output.diff {
                    for dl in diff.lines().take(24) {
                        let st = if dl.starts_with('+') && !dl.starts_with("+++") {
                            Style::default().fg(Color::Green)
                        } else if dl.starts_with('-') && !dl.starts_with("---") {
                            Style::default().fg(Color::Red)
                        } else if dl.starts_with("@@") {
                            Style::default().fg(Color::Cyan)
                        } else {
                            Style::default().fg(Color::DarkGray)
                        };
                        self.lines
                            .push(Line::from(Span::styled(format!("    {dl}"), st)));
                    }
                }
                if let Some(art) = output.artifact_path {
                    self.lines.push(Line::from(Span::styled(
                        format!("    🖼 Artifact saved: {art}"),
                        Style::default().fg(Color::Magenta),
                    )));
                }
            }
            AgentEvent::TurnCompleted {
                timings,
                steps,
                estimated_context_tokens,
                ..
            } => {
                self.flush_stream_buffers();
                self.busy = false;
                self.last_tps = timings.predicted_per_second;
                self.est_tokens = estimated_context_tokens;
                let acc = if timings.draft_n > 0 {
                    format!(
                        " | DFlash {:.0}%",
                        (timings.draft_n_accepted as f64 / timings.draft_n as f64) * 100.0
                    )
                } else {
                    String::new()
                };
                self.lines.push(Line::from(Span::styled(
                    format!(
                        "── done ({steps} step(s) | {:.1} tok/s | TTFT {:.0}ms{acc} | ctx ~{estimated_context_tokens} tok) ──",
                        timings.predicted_per_second, timings.ttft_ms
                    ),
                    Style::default().fg(Color::DarkGray),
                )));
            }
            AgentEvent::Info { message, .. } => self.push_info(message),
            AgentEvent::Error { message, .. } => {
                self.flush_stream_buffers();
                self.busy = false;
                self.push_error(message);
            }
            AgentEvent::TelemetryUpdated { telemetry } => {
                self.telemetry = telemetry;
            }
        }
    }
}

pub async fn run_tui(runtime: Arc<AgentRuntime>) -> Result<()> {
    enable_raw_mode()?;
    stdout().execute(EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout());
    let mut terminal = Terminal::new(backend)?;

    let mut rx = runtime.subscribe();
    let mut state = TuiState::new(&runtime.config.workspace.display().to_string());
    state.telemetry = runtime.fetch_telemetry().await;
    let mut last_tel = Instant::now();

    let run_res: Result<()> = loop {
        while let Ok(ev) = rx.try_recv() {
            state.handle_event(ev);
        }

        if last_tel.elapsed() >= Duration::from_secs(4) {
            last_tel = Instant::now();
            let rt = runtime.clone();
            tokio::spawn(async move {
                let _ = rt.fetch_telemetry().await;
            });
        }

        let mode_str = runtime.approval_mode().await.as_str().to_string();
        let mem_cnt = runtime.tool_ctx.store.memory_count();
        let cp_cnt = runtime.checkpoints().len();
        let sess_id = runtime.session_id().await;

        terminal.draw(|f| {
            let root = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(3), Constraint::Min(8), Constraint::Length(5)])
                .split(f.area());

            // Top status bar
            let tel = &state.telemetry;
            let nc_status = if tel.connected {
                format!(
                    "NINE-Core: {} ({}) | GPU0 {:.1}/{:.0}G ({:.0}%) | GPU1 {:.1}/{:.0}G | {:.1} t/s",
                    tel.profile,
                    tel.state,
                    tel.gpu0_vram_used_mib / 1024.0,
                    tel.gpu0_vram_total_mib / 1024.0,
                    tel.gpu0_util_pct,
                    tel.gpu1_vram_used_mib / 1024.0,
                    tel.gpu1_vram_total_mib / 1024.0,
                    if state.last_tps > 0.0 { state.last_tps } else { tel.rolling_decode_tps }
                )
            } else {
                format!("API: {} (NINE-Core telemetry offline)", runtime.config.client.api_base)
            };
            let header = Paragraph::new(Line::from(vec![
                Span::styled(" NINE-Agent ", Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)),
                Span::raw(format!("  mode:{mode_str}  |  {nc_status}")),
            ]))
            .block(Block::default().borders(Borders::ALL).title("Rust Universal Coding Agent (F2: sidebar, Ctrl+C: quit)"));
            f.render_widget(header, root[0]);

            // Middle: Transcript + Sidebar
            let mid_constraints = if state.show_sidebar {
                vec![Constraint::Min(40), Constraint::Length(34)]
            } else {
                vec![Constraint::Percentage(100)]
            };
            let mid = Layout::default()
                .direction(Direction::Horizontal)
                .constraints(mid_constraints)
                .split(root[1]);

            let mut view_lines = state.lines.clone();
            if !state.reasoning_buf.is_empty() {
                let tail: String = state.reasoning_buf.chars().rev().take(120).collect::<String>().chars().rev().collect();
                view_lines.push(Line::from(Span::styled(
                    format!("💭 {}", tail.replace('\n', " ")),
                    Style::default().fg(Color::DarkGray).add_modifier(Modifier::ITALIC),
                )));
            }
            if !state.streaming_buf.is_empty() {
                for l in state.streaming_buf.lines() {
                    view_lines.push(Line::from(Span::styled(l.to_string(), Style::default().fg(Color::White))));
                }
            }
            let total_l = view_lines.len() as u16;
            let visible_h = mid[0].height.saturating_sub(2);
            let auto_scroll = total_l.saturating_sub(visible_h);
            let eff_scroll = auto_scroll.saturating_sub(state.scroll);

            let transcript = Paragraph::new(view_lines)
                .wrap(Wrap { trim: false })
                .scroll((eff_scroll, 0))
                .block(Block::default().borders(Borders::ALL).title(if state.busy { "Transcript [GENERATING...]" } else { "Transcript" }));
            f.render_widget(transcript, mid[0]);

            if state.show_sidebar && mid.len() > 1 {
                let dflash_s = if tel.use_dflash {
                    let acc = tel.rolling_draft_acceptance.map(|a| format!(" ({:.0}%)", a * 100.0)).unwrap_or_default();
                    format!("ON n={}{acc}", tel.draft_n_max)
                } else {
                    "OFF".into()
                };
                let sb_lines = vec![
                    Line::from(Span::styled("Session", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD))),
                    Line::from(format!(" ID: {sess_id}")),
                    Line::from(format!(" Mode: {mode_str}")),
                    Line::from(format!(" Ctx: ~{} tok", state.est_tokens)),
                    Line::from(format!(" Memories: {mem_cnt}")),
                    Line::from(format!(" Undo stack: {cp_cnt}")),
                    Line::from(""),
                    Line::from(Span::styled("NINE-Core Engine", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD))),
                    Line::from(format!(" Model: {}", tel.model_name.chars().take(24).collect::<String>())),
                    Line::from(format!(" Split: {}", tel.split_mode)),
                    Line::from(format!(" DFlash-2: {dflash_s}")),
                    Line::from(format!(" GPU0: {:.0}°C {:.0}%", tel.gpu0_temp_c, tel.gpu0_util_pct)),
                    Line::from(format!(" GPU1: {:.0}°C {:.0}%", tel.gpu1_temp_c, tel.gpu1_util_pct)),
                    Line::from(""),
                    Line::from(Span::styled("Tool Capabilities", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD))),
                    Line::from(" Files / apply_patch / Git"),
                    Line::from(" PowerShell / MCP stdio"),
                    Line::from(" Win32 PC-Use & UIA"),
                    Line::from(" Pure-Rust CDP Browser"),
                    Line::from(" SQLite FTS5 Memory"),
                ];
                let sb = Paragraph::new(sb_lines).block(Block::default().borders(Borders::ALL).title("Status"));
                f.render_widget(sb, mid[1]);
            }

            // Bottom: Approval dialog OR prompt input
            if let Some(appr) = &state.pending_approval {
                let preview: String = appr.arguments.chars().take(160).collect();
                let box_p = Paragraph::new(vec![
                    Line::from(Span::styled(
                        format!("APPROVAL REQUIRED [{:?}]: {} {}", appr.risk, appr.tool_name, preview),
                        Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                    )),
                    Line::from(Span::styled(
                        "Press [y] Approve once   |   [a] Always approve this tool   |   [n] Deny",
                        Style::default().fg(Color::White),
                    )),
                ])
                .block(Block::default().borders(Borders::ALL).border_style(Style::default().fg(Color::Yellow)).title("Permission Gate"));
                f.render_widget(box_p, root[2]);
            } else {
                let inp = Paragraph::new(format!("> {}", state.input))
                    .wrap(Wrap { trim: false })
                    .block(Block::default().borders(Borders::ALL).title("Prompt (Enter: send | PgUp/PgDn: scroll | /help)"));
                f.render_widget(inp, root[2]);
            }
        })?;

        if event::poll(Duration::from_millis(40))? {
            if let Event::Key(k) = event::read()? {
                if k.kind != KeyEventKind::Press {
                    continue;
                }
                if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
                    break Ok(());
                }
                if k.code == KeyCode::F(2) {
                    state.show_sidebar = !state.show_sidebar;
                    continue;
                }
                if let Some(appr) = state.pending_approval.take() {
                    match k.code {
                        KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                            runtime
                                .resolve_approval(&appr.request_id, ApprovalDecision::ApproveOnce)
                                .await;
                        }
                        KeyCode::Char('a') | KeyCode::Char('A') => {
                            runtime
                                .resolve_approval(
                                    &appr.request_id,
                                    ApprovalDecision::ApproveAlwaysForTool,
                                )
                                .await;
                        }
                        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                            runtime
                                .resolve_approval(&appr.request_id, ApprovalDecision::Deny)
                                .await;
                        }
                        _ => {
                            state.pending_approval = Some(appr);
                        }
                    }
                    continue;
                }

                match k.code {
                    KeyCode::PageUp => state.scroll = state.scroll.saturating_add(8),
                    KeyCode::PageDown => state.scroll = state.scroll.saturating_sub(8),
                    KeyCode::Backspace => {
                        state.input.pop();
                    }
                    KeyCode::Enter => {
                        let text = state.input.trim().to_string();
                        if text == "/quit" || text == "/exit" {
                            break Ok(());
                        }
                        if !text.is_empty() && !state.busy {
                            state.input.clear();
                            state.scroll = 0;
                            let rt = runtime.clone();
                            tokio::spawn(async move {
                                let _ = rt.run_turn(&text).await;
                            });
                        }
                    }
                    KeyCode::Char(c) => {
                        state.input.push(c);
                    }
                    _ => {}
                }
            }
        }
    };

    disable_raw_mode()?;
    stdout().execute(LeaveAlternateScreen)?;
    let _ = runtime.tool_ctx.browser.close().await;
    run_res
}
