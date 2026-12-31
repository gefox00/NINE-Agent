//! Ratatui Interactive Terminal Frontend (Codex-rs TUI inspired, v0.2.0 Reliability Release).
//! - RAII `TerminalGuard` ensuring raw mode & alternate screen are ALWAYS restored even on error
//! - Explicit `TryRecvError::Lagged` recovery (never drops out of event draining)
//! - Non-overlapping telemetry refresh (`AtomicBool` guard)
//! - `Ctrl+X` active turn cancellation + `Shift+Enter`/`Ctrl+J` multiline input + `F2` status sidebar

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::ExecutableCommand;
use nine_agent_core::AgentRuntime;
use nine_protocol::{
    AgentEvent, ApprovalDecision, EventEnvelope, NineCoreTelemetry, ToolRisk, TurnRequest,
    TurnState,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use ratatui::Terminal;
use std::io::stdout;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::broadcast::error::TryRecvError;

/// RAII guard restoring terminal state unconditionally on normal exit or early `?` error.
struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode()?;
        if let Err(e) = stdout().execute(EnterAlternateScreen) {
            let _ = disable_raw_mode();
            return Err(e.into());
        }
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = stdout().execute(LeaveAlternateScreen);
    }
}

struct PendingApproval {
    request_id: String,
    tool_name: String,
    arguments: String,
    risk: ToolRisk,
}

struct TuiState {
    lines: Vec<Line<'static>>,
    input: String,
    streaming_buf: String,
    reasoning_buf: String,
    scroll: u16,
    show_sidebar: bool,
    busy: bool,
    turn_state: TurnState,
    last_seq: u64,
    telemetry: NineCoreTelemetry,
    pending_approval: Option<PendingApproval>,
    last_tps: f64,
    est_tokens: usize,
}

impl TuiState {
    fn new(workspace: &str) -> Self {
        Self {
            lines: vec![
                Line::from(vec![
                    Span::styled(
                        " Sept（セプト） / NINE-Agent v0.3 ",
                        Style::default()
                            .fg(Color::Black)
                            .bg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(format!("  Workspace: {workspace}")),
                ]),
                Line::from(Span::styled(
                    "Commands: /help /sept /skills /exp /kb /attach /mode /execmode /profile /undo /diff /compact /budget /memory /sessions /quit",
                    Style::default().fg(Color::DarkGray),
                )),
                Line::from(Span::styled(
                    "Keys: Enter=send  Shift+Enter/Ctrl+J=newline  Ctrl+X=cancel turn  F2=sidebar  Ctrl+C=quit",
                    Style::default().fg(Color::DarkGray),
                )),
                Line::from(""),
            ],
            input: String::new(),
            streaming_buf: String::new(),
            reasoning_buf: String::new(),
            scroll: 0,
            show_sidebar: true,
            busy: false,
            turn_state: TurnState::Idle,
            last_seq: 0,
            telemetry: NineCoreTelemetry::default(),
            pending_approval: None,
            last_tps: 0.0,
            est_tokens: 0,
        }
    }

    fn flush_stream(&mut self) {
        if !self.reasoning_buf.is_empty() {
            let preview: String = self.reasoning_buf.chars().take(240).collect();
            self.lines.push(Line::from(Span::styled(
                format!("💭 [thinking] {}", preview.replace('\n', " ")),
                Style::default()
                    .fg(Color::DarkGray)
                    .add_modifier(Modifier::ITALIC),
            )));
            self.reasoning_buf.clear();
        }
        if !self.streaming_buf.is_empty() {
            for l in self.streaming_buf.lines() {
                self.lines.push(Line::from(Span::styled(
                    l.to_string(),
                    Style::default().fg(Color::White),
                )));
            }
            self.lines.push(Line::from(""));
            self.streaming_buf.clear();
        }
    }

    fn handle_envelope(&mut self, env: EventEnvelope) {
        if env.seq <= self.last_seq {
            return;
        }
        self.last_seq = env.seq;
        self.handle_event(env.event);
    }

    fn handle_event(&mut self, ev: AgentEvent) {
        match ev {
            AgentEvent::TurnStarted { user_input, .. } => {
                self.flush_stream();
                self.busy = true;
                self.turn_state = TurnState::Running;
                self.lines.push(Line::from(vec![
                    Span::styled(
                        "YOU › ",
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(user_input, Style::default().fg(Color::White)),
                ]));
            }
            AgentEvent::TurnStateChanged { state, .. } => {
                self.turn_state = state;
                self.busy = state.is_active();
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
                self.flush_stream();
                let short_args: String = arguments.chars().take(120).collect();
                self.lines.push(Line::from(vec![
                    Span::styled(
                        format!("⚙ TOOL [{risk:?}] {name} "),
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(short_args, Style::default().fg(Color::DarkGray)),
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
            AgentEvent::ApprovalResolved { .. } => {
                self.pending_approval = None;
            }
            AgentEvent::ToolCallCompleted {
                name,
                output,
                duration_ms,
                ..
            } => {
                self.pending_approval = None;
                let badge = if output.ok { "✔" } else { "✖" };
                let color = if output.ok { Color::Cyan } else { Color::Red };
                let first_line: String = output
                    .content
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(120)
                    .collect();
                self.lines.push(Line::from(vec![
                    Span::styled(
                        format!("  {badge} {name} ({duration_ms}ms): "),
                        Style::default().fg(color),
                    ),
                    Span::styled(first_line, Style::default().fg(Color::Gray)),
                ]));
                if let Some(diff) = output.diff {
                    for dl in diff.lines().take(18) {
                        let style = if dl.starts_with('+') && !dl.starts_with("+++") {
                            Style::default().fg(Color::Green)
                        } else if dl.starts_with('-') && !dl.starts_with("---") {
                            Style::default().fg(Color::Red)
                        } else if dl.starts_with("@@") {
                            Style::default().fg(Color::Cyan)
                        } else {
                            Style::default().fg(Color::DarkGray)
                        };
                        self.lines
                            .push(Line::from(Span::styled(format!("    {dl}"), style)));
                    }
                }
            }
            AgentEvent::TurnCompleted {
                timings,
                steps,
                estimated_context_tokens,
                ..
            } => {
                self.flush_stream();
                self.busy = false;
                self.turn_state = TurnState::Completed;
                if timings.timings_present {
                    self.last_tps = timings.predicted_per_second;
                }
                self.est_tokens = estimated_context_tokens;
                let tps_lbl = if timings.timings_present {
                    format!("{:.1} tok/s", timings.predicted_per_second)
                } else {
                    "tok/s N/A".into()
                };
                let dflash = if timings.draft_n > 0 {
                    format!(
                        " | DFlash {:.0}%",
                        (timings.draft_n_accepted as f64 / timings.draft_n as f64) * 100.0
                    )
                } else {
                    String::new()
                };
                self.lines.push(Line::from(Span::styled(
                    format!(
                        "─── done ({steps} step | {tps_lbl} | TTFT {:.0}ms{dflash} | ctx ~{estimated_context_tokens} tok) ───",
                        timings.ttft_ms
                    ),
                    Style::default().fg(Color::DarkGray),
                )));
                self.lines.push(Line::from(""));
            }
            AgentEvent::TurnIncomplete {
                reason,
                finish_reason,
                timings,
                steps,
                estimated_context_tokens,
                ..
            } => {
                self.flush_stream();
                self.busy = false;
                self.turn_state = TurnState::IncompleteResponse;
                self.est_tokens = estimated_context_tokens;
                let fin = finish_reason.as_deref().unwrap_or("none");
                let tps_lbl = if timings.timings_present {
                    format!("{:.1} tok/s", timings.predicted_per_second)
                } else {
                    "tok/s N/A".into()
                };
                self.lines.push(Line::from(Span::styled(
                    format!(
                        "[INCOMPLETE] {reason} (steps={steps} | finish={fin} | {tps_lbl} | TTFT {:.0}ms)",
                        timings.ttft_ms
                    ),
                    Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                )));
                self.lines.push(Line::from(""));
            }
            AgentEvent::TurnCancelled { reason, .. } => {
                self.flush_stream();
                self.busy = false;
                self.turn_state = TurnState::Cancelled;
                self.pending_approval = None;
                self.lines.push(Line::from(Span::styled(
                    format!("[cancelled] {reason}"),
                    Style::default().fg(Color::Yellow),
                )));
            }
            AgentEvent::PersistenceFailed {
                operation, message, ..
            } => {
                self.lines.push(Line::from(Span::styled(
                    format!("[PERSISTENCE ERROR:{operation}] {message}"),
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                )));
            }
            AgentEvent::SessionUpdated {
                session_id, action, ..
            } => {
                self.lines.push(Line::from(Span::styled(
                    format!("[session {action}] {session_id}"),
                    Style::default().fg(Color::DarkGray),
                )));
            }
            AgentEvent::ResyncRequired { reason, .. } => {
                self.lines.push(Line::from(Span::styled(
                    format!("[resync] {reason}"),
                    Style::default().fg(Color::Yellow),
                )));
            }
            AgentEvent::Info { message, .. } => {
                for l in message.lines() {
                    self.lines.push(Line::from(Span::styled(
                        format!("[info] {l}"),
                        Style::default().fg(Color::Cyan),
                    )));
                }
            }
            AgentEvent::Error { message, .. } => {
                self.flush_stream();
                self.busy = false;
                self.turn_state = TurnState::Failed;
                self.lines.push(Line::from(Span::styled(
                    format!("[ERROR] {message}"),
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                )));
            }
            AgentEvent::TelemetryUpdated { telemetry } => {
                self.telemetry = telemetry;
            }
        }
    }
}

pub async fn run_tui(runtime: Arc<AgentRuntime>) -> Result<()> {
    let _term_guard = TerminalGuard::enter()?;
    let backend = CrosstermBackend::new(stdout());
    let mut terminal = Terminal::new(backend)?;

    let mut rx = runtime.subscribe();
    let mut state = TuiState::new(&runtime.config.workspace.display().to_string());
    state.telemetry = runtime.fetch_telemetry().await;
    let mut last_tel = Instant::now();
    let tel_inflight = Arc::new(AtomicBool::new(false));

    let run_res: Result<()> = loop {
        loop {
            match rx.try_recv() {
                Ok(env) => state.handle_envelope(env),
                Err(TryRecvError::Lagged(skipped)) => {
                    state.lines.push(Line::from(Span::styled(
                        format!("[tui] recovered from {skipped} lagged events"),
                        Style::default().fg(Color::Yellow),
                    )));
                    if let nine_agent_core::ReplayResult::Events { events, .. } =
                        runtime.events_since(state.last_seq, None)
                    {
                        for e in events {
                            state.handle_envelope(e);
                        }
                    }
                }
                Err(TryRecvError::Empty) | Err(TryRecvError::Closed) => break,
            }
        }

        if last_tel.elapsed() >= Duration::from_secs(4)
            && !tel_inflight.swap(true, Ordering::SeqCst)
        {
            last_tel = Instant::now();
            let rt = runtime.clone();
            let flag = tel_inflight.clone();
            tokio::spawn(async move {
                let _ = rt.fetch_telemetry().await;
                flag.store(false, Ordering::SeqCst);
            });
        }

        let mode_str = runtime.approval_mode().await.as_str().to_string();
        let exec_str = runtime.execution_mode().await.as_str().to_string();
        let mem_cnt = runtime.tool_ctx.store.memory_count().unwrap_or(0);
        let cp_list = runtime.checkpoints();
        let cp_cnt = cp_list.len();
        let sess_id = runtime.session_id().await;

        terminal.draw(|f| {
            let root = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(3),
                    Constraint::Min(8),
                    Constraint::Length(5),
                ])
                .split(f.area());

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
                    if state.last_tps > 0.0 {
                        state.last_tps
                    } else {
                        tel.rolling_decode_tps
                    }
                )
            } else {
                format!(
                    "API: {} (NINE-Core telemetry offline)",
                    runtime.config.client.api_base
                )
            };
            let header = Paragraph::new(Line::from(vec![
                Span::styled(
                    " NINE-Agent ",
                    Style::default()
                        .fg(Color::Black)
                        .bg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!("  {mode_str} | tools:{exec_str} | {nc_status}")),
            ]))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title("Rust Coding Agent v0.2.0 (F2: sidebar, Ctrl+X: cancel, Ctrl+C: quit)"),
            );
            f.render_widget(header, root[0]);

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
                let tail: String = state
                    .reasoning_buf
                    .chars()
                    .rev()
                    .take(120)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                view_lines.push(Line::from(Span::styled(
                    format!("💭 {}", tail.replace('\n', " ")),
                    Style::default()
                        .fg(Color::DarkGray)
                        .add_modifier(Modifier::ITALIC),
                )));
            }
            if !state.streaming_buf.is_empty() {
                for l in state.streaming_buf.lines() {
                    view_lines.push(Line::from(Span::styled(
                        l.to_string(),
                        Style::default().fg(Color::White),
                    )));
                }
            }
            let total_l = view_lines.len().min(u16::MAX as usize) as u16;
            let visible_h = mid[0].height.saturating_sub(2);
            let auto_scroll = total_l.saturating_sub(visible_h);
            let eff_scroll = auto_scroll.saturating_sub(state.scroll);

            let title = if state.busy {
                format!("Transcript [{} — Ctrl+X to cancel]", state.turn_state.as_str())
            } else {
                format!("Transcript [{}]", state.turn_state.as_str())
            };
            let transcript = Paragraph::new(view_lines)
                .wrap(Wrap { trim: false })
                .scroll((eff_scroll, 0))
                .block(Block::default().borders(Borders::ALL).title(title));
            f.render_widget(transcript, mid[0]);

            if state.show_sidebar && mid.len() > 1 {
                let dflash_s = if tel.use_dflash {
                    let acc = tel
                        .rolling_draft_acceptance
                        .map(|a| format!(" ({:.0}%)", a * 100.0))
                        .unwrap_or_default();
                    format!("ON n={}{acc}", tel.draft_n_max)
                } else {
                    "OFF".into()
                };
                let mut sb_lines = vec![
                    Line::from(Span::styled(
                        "Session",
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    )),
                    Line::from(format!(" ID: {sess_id}")),
                    Line::from(format!(" State: {}", state.turn_state.as_str())),
                    Line::from(format!(" Approval: {mode_str}")),
                    Line::from(format!(" ToolMode: {exec_str}")),
                    Line::from(format!(" Ctx: ~{} tok", state.est_tokens)),
                    Line::from(format!(" Memories: {mem_cnt}")),
                    Line::from(format!(" Undo stack: {cp_cnt}")),
                    Line::from(""),
                    Line::from(Span::styled(
                        "NINE-Core Engine",
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    )),
                    Line::from(format!(
                        " Model: {}",
                        tel.model_name.chars().take(24).collect::<String>()
                    )),
                    Line::from(format!(" Split: {} | Ctx: {}", tel.split_mode, tel.ctx)),
                    Line::from(format!(" DFlash-2: {dflash_s}")),
                    Line::from(format!(
                        " GPU0: {:.0}°C {:.0}%",
                        tel.gpu0_temp_c, tel.gpu0_util_pct
                    )),
                    Line::from(format!(
                        " GPU1: {:.0}°C {:.0}%",
                        tel.gpu1_temp_c, tel.gpu1_util_pct
                    )),
                ];
                if !cp_list.is_empty() {
                    sb_lines.push(Line::from(""));
                    sb_lines.push(Line::from(Span::styled(
                        "Recent Checkpoints",
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    )));
                    for cp in cp_list.iter().rev().take(4) {
                        sb_lines.push(Line::from(format!(
                            " {} {}",
                            cp.timestamp,
                            cp.summary.chars().take(22).collect::<String>()
                        )));
                    }
                }
                let sb = Paragraph::new(sb_lines)
                    .block(Block::default().borders(Borders::ALL).title("Status"));
                f.render_widget(sb, mid[1]);
            }

            if let Some(appr) = &state.pending_approval {
                let preview: String = appr.arguments.chars().take(160).collect();
                let box_p = Paragraph::new(vec![
                    Line::from(Span::styled(
                        format!(
                            "APPROVAL REQUIRED [{:?}]: {} {}",
                            appr.risk, appr.tool_name, preview
                        ),
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    )),
                    Line::from(Span::styled(
                        "Press [y] Approve once   |   [a] Always approve this tool   |   [n] Deny",
                        Style::default().fg(Color::White),
                    )),
                ])
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(Color::Yellow))
                        .title("Permission Gate"),
                );
                f.render_widget(box_p, root[2]);
            } else {
                let inp = Paragraph::new(format!("> {}", state.input))
                    .wrap(Wrap { trim: false })
                    .block(Block::default().borders(Borders::ALL).title(
                        "Prompt (Enter: send | Shift+Enter/Ctrl+J: newline | PgUp/PgDn: scroll | /help)",
                    ));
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
                if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('x') {
                    let sid = runtime.session_id().await;
                    runtime.cancel_turn(&sid, None).await;
                    continue;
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
                    KeyCode::Char('j') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                        state.input.push('\n');
                    }
                    KeyCode::Enter if k.modifiers.contains(KeyModifiers::SHIFT) => {
                        state.input.push('\n');
                    }
                    KeyCode::Enter => {
                        let text = state.input.trim().to_string();
                        if text == "/quit" || text == "/exit" {
                            break Ok(());
                        }
                        if !text.is_empty() && !state.busy {
                            state.input.clear();
                            state.scroll = 0;
                            state.busy = true; // Prevent double-Enter race immediately
                            let rt = runtime.clone();
                            let sid = rt.session_id().await;
                            tokio::spawn(async move {
                                if let Err(e) =
                                    rt.run_turn_request(TurnRequest::new(&sid, text)).await
                                {
                                    rt.events.emit(AgentEvent::Error {
                                        session_id: sid,
                                        message: e.to_string(),
                                    });
                                }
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

    drop(_term_guard);
    let _ = runtime.tool_ctx.browser.close().await;
    run_res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tui_state_deduplicates_seq_and_handles_cancel() {
        let mut st = TuiState::new("C:\\ws");
        let e1 = EventEnvelope::wrap(
            1,
            AgentEvent::TurnStarted {
                session_id: "s1".into(),
                turn_id: "t1".into(),
                input_id: "input_1".into(),
                user_input: "hello".into(),
            },
        );
        st.handle_envelope(e1.clone());
        let len_after_first = st.lines.len();
        // Duplicate seq must be ignored
        st.handle_envelope(e1);
        assert_eq!(st.lines.len(), len_after_first);
        assert!(st.busy);

        st.handle_envelope(EventEnvelope::wrap(
            2,
            AgentEvent::TurnCancelled {
                session_id: "s1".into(),
                turn_id: "t1".into(),
                input_id: "input_1".into(),
                output_id: "output_1".into(),
                reason: "user".into(),
            },
        ));
        assert!(!st.busy);
        assert_eq!(st.turn_state, TurnState::Cancelled);
    }
}
