# AGENTS.md — Project NINE-Agent (v0.2.0 / Sept v1.0 / `feat/v0.3.0-integration`)

Guidelines for autonomous coding agents working in `NINE-Agent/`.

## Project Overview

- **Project NINE-Agent** is a Windows-native, Local-First Rust Cargo workspace (9 crates, `Cargo.toml` v0.2.0) implementing a reliable general-purpose coding agent environment powered by **Project NINE-Core** (`../NINE-Core`, default `http://127.0.0.1:9191`) or any OpenAI-compatible API.
- Single native binary: `target/release/nine-agent.exe` providing Ratatui TUI (`tui`), Embedded Axum Desktop Web IDE (`web`, `127.0.0.1:9195`, optional synced `--mobile-port 9196`), Dedicated Smartphone PWA Server (`mobile`, `0.0.0.0:9196`, mandatory constant-time Cookie/Bearer auth + QR), and Headless CLI (`exec`, `doctor`, `tools`, `sessions`, `memory`).
- Workspace crates:
  1. `crates/nine-protocol`: Shared contracts (`TurnRequest`, `TurnState`, `ExecutionMode`, `ToolCategory`, `SideEffectClass`, `EventEnvelope`, `AgentEvent`, `PendingApprovalInfo`, `MemoryScope`, `NineError`, `BackendCapabilities`, `TokenBudgetReport`).
  2. `crates/nine-memory`: Bundled SQLite WAL + FTS5 BM25 + Japanese LIKE fallback, `v1 -> v2 -> v3` migrations with automatic pre-migration backups, `memories`, `sessions`, `archived_messages`, `turn_runs`, `checkpoints`, `rag_documents`/`rag_chunks`/`rag_chunks_fts` (local 256-dim CJK bigram/trigram + ASCII hybrid RAG in `rag.rs`), `integrity_check()`.
  3. `crates/nine-context`: `ContextManager`, versioned `StructuredSummary`, atomic tool-call grouping, CJK-aware conservative 60%/75%/90% budget evaluator, SQLite verbatim archiving, non-recursive LLM summarization with deterministic fallback.
  4. `crates/nine-core-client`: `InferenceBackend` trait (`NineCoreBackend`, `OpenAICompatibleBackend`, `MockInferenceBackend`), cancellation-aware SSE streaming, model-preserving NINE-Core profile switch, opt-in `InferencePolicy`.
  5. `crates/nine-tools`: 83 native Rust tools across 11 categories (including 7 MIT clean-room Blender 3D Maker tools in `blender_tools.rs`, 6 Hybrid RAG/Web Research tools in `rag_tools.rs`, `file_intel.rs` with `KnowledgeArtifact` enrichment, unified `analyzers.rs` supporting uncompressed/gzip/Zstd `.blend`, `skills.rs`, `evaluation.rs`, and `sept_tools.rs`), dynamic `ExecutionMode` selection, `Arc`-cached deterministic schemas, durable `CheckpointStack`, Win32 PC-Use, pure-Rust CDP browser, MCP stdio manager.
  6. `crates/nine-agent-core`: `AgentRuntime`, sequenced `EventHub` (2048-event replay ring), explicit `run_turn_request`, per-session locks + orthogonal `ResourceLocks`, session-bound single-use TTL approvals, `/rag` slash command + budget-capped RAG context injection, crash recovery (`Interrupted`).
  7. `crates/nine-tui`: Ratatui TUI with RAII `TerminalGuard`, lag recovery, seq dedup, `Ctrl+X` cancellation.
  8. `crates/nine-web`: Axum Desktop IDE & Mobile PWA (`assets/*` embedded via `include_str!`, including offline XSS-safe GFM `markdown.js`, collapsible `<details>` tool logs, cross-device `/api/approvals`, `/api/rag/*`, multi-format `/api/artifacts/{filename}`), `DeltaCoalescer`, `RecvError::Lagged` replay/`ResyncRequired`, 20s ping heartbeat, read-only `GET /api/sessions/{id}`, reproducible `examples/bench_suite.rs`.
  9. `crates/nine-cli`: Unified `clap` CLI, redacted rotating JSON tracing logs, expanded `doctor`.

## Build, Quality Gate & Benchmark Commands

Prepend `%USERPROFILE%\.cargo\bin` to `PATH` if Cargo is not in the default shell `PATH` (or run `.\scripts\check.ps1`):

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;" + $env:PATH
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
.\target\release\nine-agent.exe doctor
.\scripts\run_benchmarks.ps1 -Mode mock
```

## Non-Negotiable Architecture & Safety Rules

- **Never reintroduce global `active_session_id` execution coupling**: Always propagate explicit `session_id` via `TurnRequest` and keep `GET /api/sessions/{id}` strictly read-only.
- **Never hold session/memory map locks across network, tool, or approval I/O**.
- **Never suppress compiler/clippy warnings with `#[allow(...)]` hacks**; refactor cleanly.
- **Never swallow persistence failures**: propagate typed errors, flag `unsaved = true`, and emit `AgentEvent::PersistenceFailed`.
- **Never split `assistant(tool_calls)` from matching `tool` responses** during compaction or cancellation.
- **Never auto-replay side-effecting tools during crash recovery**.
- **Never copy GPL-3.0 code** into this MIT repository (e.g., `blender_tools.rs` remains a clean-room Rust CLI wrapper around the user's separately installed Blender executable; `skills/procedural-character-modeling/` is clean-room procedural Python with zero asset copying).
- **Never push to external remotes or publish releases without explicit user confirmation**.
- **Use honest terminology (HR-06)**: label RAG/knowledge indexing as `"知識登録"` (`model_weights_modified: false`), never as neural weight training.
