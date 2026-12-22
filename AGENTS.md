# AGENTS.md — Project NINE-Agent (v0.2.0 / `main` — Sept v1.0 + HIVE v1)

Guidelines for autonomous coding agents working in `NINE-Agent/`.

## Project Overview

- **Project NINE-Agent** is a Windows-native, Local-First Rust Cargo workspace (9 crates, `Cargo.toml` v0.2.0) implementing a reliable general-purpose coding agent environment powered by **Project NINE-Core** (`../NINE-Core`, default `http://127.0.0.1:9191`) or any OpenAI-compatible API.
- Single native binary: `target/release/nine-agent.exe` providing Ratatui TUI (`tui`), Embedded Axum Desktop Web IDE (`web`, `127.0.0.1:9195`, optional synced `--mobile-port 9196`), Dedicated Smartphone PWA Server (`mobile`, `0.0.0.0:9196`, mandatory constant-time Cookie/Bearer auth + QR), and Headless CLI (`exec`, `doctor`, `tools`, `sessions`, `memory`).
- Workspace crates:
  1. `crates/nine-protocol`: Shared contracts (`TurnRequest`, `TurnState`, `ExecutionMode`, `ToolCategory`, `SideEffectClass`, `EventEnvelope`, `AgentEvent`, `PendingApprovalInfo`, `MemoryScope`, `NineError`, `BackendCapabilities`, `TokenBudgetReport`).
  2. `crates/nine-memory`: Bundled SQLite WAL + FTS5 BM25 + Japanese LIKE fallback, `v1 -> v2 -> v3 -> v4` migrations with automatic pre-migration backups, `memories`, `sessions`, `archived_messages`, `turn_runs`, `checkpoints`, KB v4 tables (`rag_documents`/`rag_chunks`/`rag_chunks_fts`/`rag_sources`/`rag_revisions`/`rag_entities`/`rag_relations`/`rag_chunk_embeddings`/`experiences`/`attachments_registry`), `integrity_check()`.
  3. `crates/nine-context`: `ContextManager`, versioned `StructuredSummary`, atomic tool-call grouping, CJK-aware conservative 60%/75%/90% budget evaluator, SQLite verbatim archiving, non-recursive LLM summarization with deterministic fallback.
  4. `crates/nine-core-client`: `InferenceBackend` trait (`NineCoreBackend`, `OpenAICompatibleBackend`, `MockInferenceBackend`), cancellation-aware SSE streaming, model-preserving NINE-Core profile switch, opt-in `InferencePolicy`.
  5. `crates/nine-tools`: 104 native Rust tools across 11 categories (`web_search.rs` w/ 14/16 free keyless providers incl. local `nine-searxng`, `creative_tools.rs` Unity/VCC/VRChat/HF/Vision/Pipeline/Mech/OSC, `modeling_router.rs` BAB SDF/`sand3d`/SolidCraft router + Clean Room guard, `mcp_client.rs` stdio + Streamable HTTP/SSE + `"mcpServers"` alias, 7 MIT clean-room Blender 3D tools in `blender_tools.rs`, Hybrid RAG tools in `rag_tools.rs`, `file_intel.rs` w/ `KnowledgeArtifact`, unified `analyzers.rs` supporting uncompressed/gzip/Zstd `.blend`, `skills.rs`, `evaluation.rs`, `sept_tools.rs`), 19 skills (`14` active / `4` validated / `1` draft), dynamic `ExecutionMode` selection, `Arc`-cached schemas, durable `CheckpointStack`, Win32 PC-Use, pure-Rust CDP browser.
  6. `crates/nine-agent-core`: `AgentRuntime`, `sept.rs`, `hive/` (`types.rs`, `governor.rs`, `scheduler.rs`, `dag.rs`, `workspace.rs`, `protocol.rs`, `runtime.rs` — single-flight shared `Arc<dyn InferenceBackend>`, isolated contexts, resource locks, review loop), sequenced `EventHub` (2048-event replay ring), explicit `run_turn_request`, per-session locks + orthogonal `ResourceLocks`, session-bound single-use TTL approvals, `/rag` & `/hive` slash commands, crash recovery (`Interrupted`).
  7. `crates/nine-tui`: Ratatui TUI with RAII `TerminalGuard`, lag recovery, seq dedup, `Ctrl+X` cancellation.
  8. `crates/nine-web`: Axum Desktop IDE & Mobile PWA (`assets/*` embedded via `include_str!`, offline XSS-safe GFM `markdown.js` w/ inline workspace image rendering, collapsible `<details>` tool logs, `/api/approvals`, `/api/rag/*`, `/api/search/status`, `/api/integrations/status`, `/api/workspace-media`, `sept_routes.rs`, `hive_routes.rs`, multi-format `/api/artifacts/{filename}`), `DeltaCoalescer`, `RecvError::Lagged` replay/`ResyncRequired`, 20s ping heartbeat, read-only `GET /api/sessions/{id}`, reproducible `examples/bench_suite.rs`.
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
- **Never copy GPL-3.0 code** into this MIT repository (e.g., `blender_tools.rs` invokes the user's Blender executable; `scripts/bab_shape_mcp.py` invokes out-of-tree `.nine-agent/backends/blender-agent-bridge/`; `skills/procedural-character-modeling/` is clean-room procedural Python with zero asset copying).
- **Never push to external remotes or publish releases without explicit user confirmation**.
- **Use honest terminology (HR-06)**: label RAG/knowledge indexing as `"知識登録"` (`model_weights_modified: false`), never as neural weight training.
- **HIVE invariants (`.ael/spec/hive.k`)**: share one `Arc<dyn InferenceBackend>` (never duplicate-load weights), drop `InferencePermit` before every tool call, keep child permissions strictly subsetted (`PermissionSet::derive_child`), never auto-grant human-approval permissions (`VrcUpload`, `PaidApi`, etc.), never mark reasoning-only responses `Completed`, never mutate locked acceptance criteria, and persist only independently verified artifacts to long-term memory.
