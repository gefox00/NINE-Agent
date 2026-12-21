# Phase 0 Issue Register — Project NINE-Agent (Source-Verified)

Severity definitions:
- **P0**: Data loss, wrong-target execution, state corruption, or silent event death
- **P1**: Reliability, performance, recoverability, or safety gaps
- **P2**: Maintainability, extensibility, documentation drift
- **P3**: UX polish and minor improvements

---

## P0 — Critical Issues

| ID | Area | Source Evidence | Root Cause & Impact | Target Phase |
|---|---|---|---|---|
| **P0-01** | Session Isolation | `nine-web/src/lib.rs:573-580`, `nine-agent-core/src/lib.rs:52,566-569` | `handle_ws` calls `switch_session(id)` then `run_turn(text)`, which reads global `active_session_id`. Concurrent PC + Mobile messages race and execute inside the wrong session. | Phase 1 |
| **P0-02** | In-Flight State Overwrite | `nine-agent-core/src/lib.rs:225-237,499-510`, `nine-web/src/lib.rs:920` | `switch_session` / `resume_session` / `GET /api/sessions/{id}` reload from SQLite without holding `turn_lock_for(id)`, overwriting uncommitted in-RAM messages of an active turn. | Phase 1 |
| **P0-03** | Delete vs Active Turn Race | `nine-agent-core/src/lib.rs:239-246,725` | `delete_session` removes session without acquiring lock or cancelling in-flight turn; completing turn resurrects deleted session in SQLite; also creates ghost `active_session_id` without `ensure_session`. | Phase 1 |
| **P0-04** | Approval Misrouting | `nine-agent-core/src/lib.rs:512-563` | `check_approval` tags `ApprovalRequired` with global `self.session_id()` instead of the executing turn's `sid`; `pending_approvals` lacks `session_id` binding & TTL. | Phase 1 / 5 |
| **P0-05** | Destructive Context Compaction | `nine-agent-core/src/lib.rs:458-493` | `compact_history` truncates older messages to 160 chars, discards originals permanently, operates without `turn_lock_for`, and can split `assistant(tool_calls)` from `tool` responses (breaking OpenAI API sequence). | Phase 3 |
| **P0-06** | Silent Persistence Failure | `nine-agent-core/src/lib.rs:114-122`, `nine-memory/src/lib.rs:23-29,290,314` | `persist_session` discards errors via `let _ = session_save(...)`. SQLite lacks `PRAGMA busy_timeout`, panics on mutex poison (11x `.unwrap()`), and silently replaces corrupted JSON with `vec![]`. | Phase 2 |
| **P0-07** | Silent WebSocket Lag Death | `nine-web/src/lib.rs:559-567`, `nine-tui/src/lib.rs:248` | `while let Ok(ev) = rx.recv().await` permanently exits on `RecvError::Lagged(n)` while leaving WS open; client stops receiving all future tokens/approvals/completions with `#sendBtn` stuck disabled. | Phase 4 |
| **P0-08** | False-Positive Undo & Tool Panics | `nine-tools/src/lib.rs:41,53,58,83`, `browser_tools.rs:260`, `mcp_client.rs:153,165`, `pcuse_tools.rs:470-473` | Unreadable file checkpoint returns fake "Restored"; concurrent `.unwrap()` panics in browser/MCP tools; unchecked `GlobalLock` null pointer UB in Win32 clipboard write. | Phase 2 |

---

## P1 — Reliability, Performance & Recovery Issues

| ID | Area | Source Evidence | Root Cause & Impact | Target Phase |
|---|---|---|---|---|
| **P1-01** | No Turn Cancellation / Recovery | `nine-agent-core/src/lib.rs:566-738`, `nine-core-client/src/lib.rs:158`, `shell_tools.rs:72-85` | No `CancellationToken`, no explicit turn states, HTTP stream cannot abort mid-generation, timed-out PowerShell children lack `.kill_on_drop(true)`, no interrupted-turn recovery after crash/restart. | Phase 5 |
| **P1-02** | Unconditional 35-Tool Schema Bloat | `nine-agent-core/src/lib.rs:590`, live NINE-Core benchmark | Sends all 35 tools (`3,802` prompt tokens, `4,988 ms` Prefill/TTFT) even for a simple Japanese greeting (vs `177` tokens / `339 ms` without tools — 14.7x TTFT penalty). | Phase 6 |
| **P1-03** | NINE-Core Integration & Model Reset | `nine-core-client/src/lib.rs:379-399`, `NINE-Core/nine_server.py:680` | `switch_nine_core_profile` sends only `{"profile"}` without preserving current `model` path (causing NINE-Core to revert to `DEFAULT_MODEL`), 180s timeout < server 240s, no `InferenceBackend` trait, no context-limit discovery or profile hysteresis. | Phase 7 |
| **P1-04** | Memory Lifecycle Limitations | `nine-memory/src/lib.rs:30-46` | Missing scopes (`user/project/session/temporary`), missing `source/confidence/last_accessed/superseded_by/expires_at`, no deduplication, no token-budgeted injection. | Phase 8 |
| **P1-05** | Lack of Observability & Diagnostics | Workspace-wide, `nine-cli/src/main.rs:197-233` | No structured `tracing` logs, no secret-redacted rotating log file, `doctor` does not verify SQLite integrity, disk free space, MCP servers, or recent fatal errors. | Phase 8 |
| **P1-06** | Shared Resource Contention | `nine-agent-core/src/lib.rs:699` | Concurrent sessions lack workspace-edit / desktop / browser resource arbitration independent of per-session turn locks. | Phase 1 |
| **P1-07** | Client-Side Reconnect & Replay Fidelity | `app.js:96-101,138-219,320-322`, `mobile.js:8,61-74,128-211,535-543` | No `last_seq` resync on WS reconnect; `mobile.js` `initialReplayed` wipes live tool cards/diffs on poll; PC reload loses chat log; `sessionBusy` leaks permanently on fetch throw; `handleEvent` mixes cross-session events; `app.js` unescaped `innerHTML` XSS. | Phase 4 |

---

## P2 — Maintainability & Documentation Issues

| ID | Area | Source Evidence | Root Cause & Impact | Target Phase |
|---|---|---|---|---|
| **P2-01** | README vs Implementation Drift | `README.md:11,21-23,103-104,130,143-147` | Lists `mcp_call` (actual `mcp_call_tool`), claims TUI `Shift+Enter`/`Ctrl+J` newline (not implemented), claims loopback-only despite default mobile LAN port, describes `/compact` as LLM summary. | Phase 11 |
| **P2-02** | Zero Core Tests & No CI | `crates/nine-agent-core`, `.github/workflows/` | 0 unit tests in `nine-agent-core`; no GitHub Actions workflow. | Phase 10 |
| **P2-03** | TUI Raw-Mode Leak & Unbounded Telemetry Spawn | `nine-tui/src/lib.rs:255,384-387` | Early `?` exit skips `disable_raw_mode()` / `LeaveAlternateScreen`; 4s telemetry spawn can pile up if backend stalls. | Phase 4 / 5 |
| **P2-04** | Malformed Tool JSON Silent Coercion | `nine-agent-core/src/lib.rs:698` | `serde_json::from_str().unwrap_or_else(|_| json!({}))` hides malformed tool arguments from LLM instead of returning a parse error. | Phase 2 |

---

## P3 — UX & Minor Improvements

| ID | Area | Source Evidence | Root Cause & Impact | Target Phase |
|---|---|---|---|---|
| **P3-01** | Missing Profiles in Web/Mobile Dropdowns | `index.html:42-48`, `mobile.html:182-188` | Only 5 of 9 NINE-Core profiles shown (`FAST_DECODE`, `FAST_PREFILL`, `LOW_POWER`, `LOW_VRAM` missing). | Phase 7 |
| **P3-02** | Static Regex Recompile | `nine-core-client/src/lib.rs:410` | Compiles `<tool_call>` regex on every fallback parse instead of `OnceLock`. | Phase 2 |
| **P3-03** | Non-Windows `PcUiTreeTool` Guard | `pcuse_tools.rs:786-832` | Missing `#[cfg(not(windows))]` fallback consistency. | Phase 2 |
