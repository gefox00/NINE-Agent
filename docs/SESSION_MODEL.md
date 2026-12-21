# Session Isolation & Concurrency Model (v0.2.0)

## 1. Problem Resolved from v0.1.0

In v0.1.0, `AgentRuntime` maintained a single global `active_session_id` used both for UI selection and for resolving which session `run_turn()` executed against. Concurrent Desktop + Mobile requests, rapid session switching during inference, or `GET /api/sessions/{id}` reloading SQLite over in-flight RAM state could cross-contaminate histories or roll back turns.

## 2. Explicit `TurnRequest` Architecture

Every execution entry point now targets an explicit `session_id`:

```rust
pub struct TurnRequest {
    pub session_id: String,
    pub turn_id: Option<String>,
    pub user_input: String,
    pub client_id: Option<String>,
    pub workspace_id: Option<String>,
    pub execution_mode: Option<ExecutionMode>,
    pub max_steps: Option<usize>,
}
```

- `run_turn_request(req)` operates exclusively on `req.session_id`.
- Legacy `run_turn(input)` delegates to `run_turn_request(TurnRequest::new(self.session_id().await, input))` for backward compatibility only.
- UI selection (`default_session_id`) is completely decoupled from active turns.
- WebSocket `Send` and `Cancel` actions carry explicit `session_id` (and optional `client_id` / `turn_id`).
- Both Desktop (`app.js`) and Mobile (`mobile.js`) filter incoming `EventEnvelope`s strictly by `ev.session_id === activeSessionId` and switch sessions using the strictly read-only `GET /api/sessions/{id}` endpoint without mutating server-wide default selection.

## 3. Lock Hierarchy (Deadlock-Free by Construction)

`AgentRuntime` separates locks into orthogonal domains and NEVER holds map locks across I/O:

| Lock | Granularity | Held Across I/O? | Purpose |
|---|---|---|---|
| `session_locks[session_id]` | Per-session `tokio::sync::Mutex` | Yes (serializes turns & compaction for ONE session) | Guarantees strict FIFO ordering of turns and prevents compaction/turn races within the same session while allowing other sessions to run in parallel. |
| `resource_locks.workspace_fs` | Global `tokio::sync::Mutex` | During workspace file writes/edits/patches only | Prevents two parallel sessions from corrupting the same workspace file simultaneously. |
| `resource_locks.desktop` | Global `tokio::sync::Mutex` | During Win32 keyboard/mouse/window actions only | Serializes physical desktop input across concurrent sessions. |
| `resource_locks.browser` | Global `tokio::sync::Mutex` | During CDP browser navigation/mutation only | Serializes shared browser automation state. |
| `sessions` (`RwLock<HashMap>`) | In-memory snapshot map | **NEVER** (microsecond clone/mutate only) | Protects in-RAM `SessionState` records without blocking concurrent readers or LLM streaming. |
| `deleted_sessions` (`RwLock<HashSet>`) | Tombstone set | **NEVER** | Prevents a session deleted mid-inference from being resurrected by `persist_session`. |
| `pending_approvals` (`Mutex<HashMap>`) | Pending approval map | **NEVER** (pop & drop before awaiting oneshot) | Stores session-bound single-use approval channels with expiration timestamps. |

## 4. Race Condition Defenses

- **Cold-load only (`ensure_session_loaded`)**: SQLite is queried ONLY when `session_id` is absent from RAM. Reloading a session in another UI tab never overwrites an active session's in-flight messages.
- **Read-only `GET /api/sessions/{id}`**: Inspects in-RAM state (or cold-loads if absent) without changing `default_session_id` or clobbering active turns.
- **Delete during inference**: `delete_session(id)` marks `id` in `deleted_sessions`, cancels any active `CancellationToken`, denies all session-scoped approvals, removes the session from RAM and SQLite, and ensures the unwinding turn skips `persist_session`.
- **Approval bound to session**: `ApprovalRequired` events carry `session_id`, `turn_id`, `side_effect`, and `expires_at`. Switching sessions in the UI never reroutes or loses an approval prompt; `GET /api/state?session_id=...` and `GET /api/sessions/{id}` restore pending approvals for that session upon reload or reconnect.
- **Compaction serialization**: `compact_session(id)` acquires `turn_lock_for(id)` before compacting so manual compaction cannot race with an in-flight turn on the same session.

## 5. Verified Regression Tests

All of the following are verified in `crates/nine-agent-core/src/lib.rs` and `crates/nine-web/src/lib.rs`:

- `test_p0_concurrent_pc_and_mobile_session_isolation`
- `test_p0_switch_and_delete_during_inflight_inference`
- `test_p0_approval_bound_to_executing_session_across_switch`
- `test_p0_compaction_during_active_turn_and_persistence_error_notification`
- `test_p0_ws_dual_clients_pc_and_mobile_no_cross_contamination`
