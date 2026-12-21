# Cancellation, Persistence Failure & Crash Recovery (v0.2.0)

## 1. Explicit Turn Lifecycle (`TurnState`)

Every turn transitions explicitly through:

- `Idle`
- `Queued`
- `Running`
- `WaitingForApproval`
- `ExecutingTool`
- `Compacting`
- `Cancelling`
- `Cancelled`
- `Completed`
- `Failed`
- `Interrupted`

State transitions emit critical `AgentEvent::TurnStateChanged { session_id, turn_id, state, cancellable, detail }` events so Desktop Web IDE, Mobile PWA, and TUI accurately show both current phase and whether cancellation is safe.

## 2. Cooperative & Process-Level Cancellation

- **Triggering Cancellation**:
  - Desktop Web IDE: `⏹ 中断` button (WS `cancel` action + `POST /api/sessions/{id}/cancel` fallback)
  - Mobile PWA: `⏹` button in composer
  - TUI: `Ctrl+X`
- **Mid-Stream LLM Abort**: `LlmClient::chat_stream_cancellable` races `tokio::select!` between the HTTP SSE stream and `CancellationToken::cancelled()`. Cancelling immediately drops the streaming future and closes the HTTP connection.
- **Approval Wait Abort**: Cancelling a session waiting on `ApprovalRequired` immediately resolves all pending approvals for that session with `Deny` and unblocks the turn loop.
- **Child Process Cleanup**: `ShellTool` (`run_command`) and `GitTool` spawn subprocesses with `.kill_on_drop(true)` and select against `CancellationToken::cancelled()` and execution timeout, ensuring no orphaned PowerShell or git processes remain after cancellation.
- **History Integrity on Cancel**: If a turn is cancelled mid-way through a multi-tool batch after `assistant(tool_calls)` was appended, every remaining unexecuted `tool_call` receives an explicit synthetic `role: "tool"` cancellation message so the session history remains valid for subsequent turns.

## 3. Crash Recovery (`Interrupted` Runs Without Side-Effect Replay)

1. When a turn starts, `AgentRuntime` writes a `TurnRunRecord` (`state = Running`) to SQLite `turn_runs`.
2. Before executing any tool whose `SideEffectClass != None` (`WorkspaceFile`, `ShellCommand`, `DesktopInput`, `BrowserState`, `ExternalNetwork`, `MemoryWrite`), its tool name and side-effect class are appended to `executed_side_effects` in `turn_runs`.
3. On normal completion, failure, or cancellation, `turn_runs.state` is finalized (`Completed`, `Failed`, or `Cancelled`).
4. If the process crashes, loses power, or is force-killed mid-turn, the next startup runs `AgentStore::recover_interrupted_turns()`:
   - Every stale active row (`Queued`, `Running`, `WaitingForApproval`, `ExecutingTool`, `Compacting`, `Cancelling`) is transitioned to `TurnState::Interrupted`.
   - `AgentRuntime.recovered_interrupted` exposes these records to `/api/state`, Web/Mobile UI banners, and `nine-agent doctor`.
   - **CRITICAL SAFETY GUARANTEE**: Recovery NEVER automatically re-executes file writes, shell commands, desktop inputs, or browser actions. The user can inspect the recorded `executed_side_effects` and decide whether to resume or undo via checkpoints.

## 4. Persistence Failure Handling

- All `persist_session` failures return an error instead of being ignored with `let _ =`.
- On failure, the runtime:
  1. Sets `session.unsaved = true` in RAM.
  2. Logs a structured tracing `error!` with `session_id`, `operation`, and `retryable`.
  3. Emits critical `AgentEvent::PersistenceFailed { session_id, operation, message, retryable }`.
- Desktop and Mobile UIs display a dedicated red persistence alert banner (`#persistBanner` / `#mPersistBanner`) and show a `⚠未保存` badge in the session list until a subsequent save succeeds.

## 5. Durable File Checkpoints & Undo Scope

- File edits (`write_file`, `edit_file`, `apply_patch`) persist before-image checkpoints to SQLite `checkpoints` (loaded back on startup) in addition to the in-memory `CheckpointStack`.
- **Undo Scope**: `/undo` (`POST /api/undo`) reliably reverts workspace file modifications created by `write_file`, `edit_file`, and `apply_patch`. Shell commands (`run_command`), desktop UI actions (`pc_*`), browser mutations (`browser_*`), and external MCP side effects are NOT automatically reversible by file checkpoints and are explicitly classified via `SideEffectClass`.
