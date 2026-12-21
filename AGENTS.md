# AGENTS.md — Project NINE-Agent

Guidelines for autonomous coding agents working in `NINE-Agent/`.

## Project Overview

- **Project NINE-Agent** is a standalone Rust Cargo workspace implementing a general-purpose coding agent environment natively powered by **Project NINE-Core** (`../NINE-Core`, default `http://127.0.0.1:9191`).
- Single native Windows binary: `target/release/nine-agent.exe` providing Ratatui TUI (`tui`), Embedded Axum Web IDE (`web`, `127.0.0.1:9195`, optional synced `--mobile-port 9196`), Dedicated Smartphone PWA Server (`mobile`, `0.0.0.0:9196`, `/m`, mandatory constant-time Cookie/Bearer token auth + SVG/Unicode QR), and Headless CLI (`exec`, `doctor`, `tools`, `sessions`, `memory`).
- Workspace crates:
  1. `crates/nine-protocol`: Shared protocol types, `AgentEvent`, `ApprovalMode`, `ToolRisk`, `ChatMessage`, `NineCoreTelemetry`.
  2. `crates/nine-memory`: Bundled SQLite + FTS5 BM25 + Japanese LIKE fallback memory & session store, `AGENTS.md`/`CLAUDE.md`/`.nine-agent/skills/*.md` rule loader.
  3. `crates/nine-core-client`: OpenAI-compatible SSE streaming client (`content`, `reasoning_content`, incremental `tool_calls` delta assembly, `<tool_call>` fallback) + NINE-Core `/nine/*` telemetry & profile switcher.
  4. `crates/nine-tools`: 35 native Rust tools (File ops, Codex `apply_patch`, Git, PowerShell `run_command`, Win32 native PC-Use GDI/SendInput/Clipboard/UIAutomation, Pure-Rust CDP WebSocket browser automation, SQLite Memory, NINE-Core control, MCP stdio client) + `CheckpointStack` undo.
  5. `crates/nine-agent-core`: Event-driven ReAct loop, `ApprovalGate`, slash commands, context compaction, session persistence.
  6. `crates/nine-tui`: Ratatui interactive split-pane terminal UI.
  7. `crates/nine-web`: Embedded Axum HTTP + WebSocket Web Coding Agent IDE (`assets/{index.html,styles.css,app.js}` embedded via `include_str!`).
  8. `crates/nine-cli`: Unified `clap` CLI entrypoint.

## Build & Verification Commands

Prepend `%USERPROFILE%\.cargo\bin` to `PATH` if Cargo is not yet in the shell's default `PATH`:

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;" + $env:PATH
.\scripts\build.ps1
.\scripts\run_tests.ps1
.\scripts\check.ps1   # fmt --check + clippy (-D warnings) + tests (quality gate)
.\target\release\nine-agent.exe doctor
```

## Safety & Isolation Rules

- Never modify `../NINE-Core`, LM Studio (`%USERPROFILE%\.lmstudio`), or models in `D:\AI\LLM\`.
- Never commit `target/`, `logs/`, or `.nine-agent/` runtime databases/artifacts.
- Keep `ToolContext::resolve_path(..., true)` workspace boundary checks strict for all file-mutating tools.
- Keep CDP browser launches isolated to temporary `--user-data-dir` profiles and always clean up child processes via `BrowserManager::close()`.
- Do not push to external remotes without explicit user instruction.
