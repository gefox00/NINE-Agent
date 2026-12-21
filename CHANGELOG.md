# Changelog

All notable changes to Project NINE-Agent are documented in this file.

## [0.2.0] - 2026-12-21 — Reliability Release

### Added
- **Dedicated Context Management Crate (`crates/nine-context`)**:
  - Versioned `StructuredSummary` preserving current objective, completed/pending tasks, confirmed decisions, Japanese/English spec revisions (`SpecRevision`), rejected alternatives, modified files, important parameters, verification results, and archive references.
  - Atomic `assistant(tool_calls)` + `tool` logical grouping with `verify_tool_call_integrity`.
  - Conservative CJK-aware token estimation (`is_estimated = true`) and configurable 60% (`PreventiveTidy`) / 75% (`CompressHistory`) / 90% (`ForceBudgetTrim`) budget thresholds.
  - Non-destructive SQLite verbatim archiving (`archived_messages`) with `context_retrieve` tool and `GET /api/archive/{archive_id}` endpoint.
  - Non-recursive LLM summarization with deterministic structured fallback on failure.
- **Session Isolation & Resource Locking**:
  - Explicit `TurnRequest { session_id, turn_id, user_input, client_id, workspace_id, execution_mode, max_steps }` eliminating shared `active_session_id` execution coupling.
  - Per-session turn/compaction serialization locks plus orthogonal shared-resource locks (`workspace_fs`, `desktop`, `browser`).
  - Session-bound, single-use TTL approval requests restored across reconnects and UI switches.
  - Strictly read-only `GET /api/sessions/{id}` and session-scoped `POST /api/sessions/{id}/{cancel,compact}`, `GET /api/sessions/{id}/events`.
- **WebSocket Reliability & Resync (`nine-web`, Desktop/Mobile JS)**:
  - `EventHub` with monotonic sequence numbers (`seq`) and 2,048-event replay ring buffer.
  - Explicit `RecvError::Lagged` recovery via replay or `AgentEvent::ResyncRequired` (never silently terminates WS sender task).
  - 35ms / 512-byte streaming delta coalescing with immediate flush before every critical event, 20s WS ping heartbeat, exponential-backoff client reconnect with `?last_seq=`, and strict per-session UI filtering.
- **Turn Lifecycle, Cancellation & Crash Recovery**:
  - Explicit `TurnState` (`Idle`, `Queued`, `Running`, `WaitingForApproval`, `ExecutingTool`, `Compacting`, `Cancelling`, `Cancelled`, `Completed`, `Failed`, `Interrupted`).
  - `CancellationToken` mid-stream LLM abort, approval-wait cancellation, and `.kill_on_drop(true)` subprocess termination for shell/git tools.
  - SQLite `turn_runs` tracking executed side effects; startup recovery marks stale active runs `Interrupted` without automatically re-running side effects.
  - Cancel controls in Desktop Web IDE, Mobile PWA, and TUI (`Ctrl+X`).
- **Dynamic Tool Registry & Execution Modes**:
  - 11 `ToolCategory` domains, 8 `ExecutionMode` presets (`auto`, `chat`, `coding`, `research`, `desktop`, `maker`, `maintenance`, `all_tools`), `Arc`-cached deterministic tool schemas, plus `tool_search` and `tool_enable_category` for mid-turn expansion without weakening approval policies.
- **NINE-Core Native Integration (`nine-core-client`)**:
  - `InferenceBackend` trait (`NineCoreBackend`, `OpenAICompatibleBackend`, `MockInferenceBackend`), `BackendCapabilities` with live `ctx` discovery, model-preserving `POST /nine/load` profile switching (260s timeout), and opt-in `InferencePolicy` with cooldown & hysteresis.
- **Memory Hierarchy & Observability**:
  - SQLite schema migration `v1 -> v2` with automatic pre-migration `.bak_v*` backup, `PRAGMA busy_timeout = 5000`, retryable `SQLITE_BUSY` exponential backoff, and typed `MemoryError`.
  - 6 memory scopes (`global`, `user`, `workspace`, `project`, `session`, `temporary`), provenance/confidence/expiration/superseding metadata, exact deduplication, and token-budgeted pinned memory injection.
  - Redacted size-capped rotating structured JSON logs (`.nine-agent/logs/nine_agent.log`), expanded `nine-agent doctor`, durable SQLite `checkpoints`.
- **Benchmarks, Regression Tests & CI**:
  - Reproducible B01–B10 benchmark harness (`crates/nine-web/examples/bench_suite.rs` & `scripts/run_benchmarks.ps1`) supporting isolated Mock and Live NINE-Core modes.
  - Expanded workspace test suite from 10 to 32 tests covering every P0/P1 failure mode.
  - Added `.github/workflows/ci.yml` for Windows & Linux verification and full v0.2.0 documentation suite (`docs/*.md`).

### Fixed
- Eliminated `RecvError::Lagged` silent WebSocket and TUI event stream death.
- Eliminated silent `let _ = persist_session` error swallowing; persistence errors now mark `unsaved = true` and emit `AgentEvent::PersistenceFailed` to UIs.
- Fixed `POST /nine/load` profile switching reverting to `DEFAULT_MODEL` when `model` was omitted.
- Fixed Win32 `GlobalLock` null dereference / leak in `pc_clipboard`, GDI handle null checks in `pc_screenshot`, 15s timeout & non-Windows compile safety in `pc_ui_tree`.
- Fixed `browser_navigate` race and temporary CDP user-data-dir cleanup, and TOCTOU race in `McpManager`.
- Fixed XSS vectors in Desktop `app.js`, `sessionBusy` stuck lock on fetch error, `mobile.js` `initialReplayed` live-card wipe, and missing `TerminalGuard` RAII cleanup in `nine-tui`.
- Fixed `README.md` tool name (`mcp_call_tool`), LAN binding explanation, and profile list mismatches.

## [0.1.0] - 2026-12-21

- Initial release with 8-crate Rust workspace, Ratatui TUI, Desktop Web IDE, Smartphone PWA server with QR/token auth, 35 native Rust tools, SQLite FTS5 memory, and Project NINE-Core integration.
