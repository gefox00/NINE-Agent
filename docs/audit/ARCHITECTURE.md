# Phase 0 Architecture Audit — Project NINE-Agent (v0.1.0 Baseline)

## 1. Crate Dependency Graph & Responsibilities

```text
nine-cli (binary: tui | web | mobile | exec | doctor | tools | sessions | memory)
 ├── nine-tui          (Ratatui terminal frontend)
 ├── nine-web          (Axum HTTP + WS Desktop IDE & Smartphone PWA server)
 └── nine-agent-core   (ReAct loop, session state, approval gate, slash cmds, compaction)
      ├── nine-tools        (35 tools: FS, Patch, Git, Shell, Win32 PC-Use, CDP Browser, Memory, NINE-Core, MCP)
      │    ├── nine-core-client  (OpenAI SSE client + NINE-Core HTTP polling/profile switch)
      │    ├── nine-memory       (Bundled SQLite + FTS5 memories & sessions + workspace rules)
      │    └── nine-protocol     (Shared wire/event/message types)
      ├── nine-core-client
      ├── nine-memory
      └── nine-protocol
```

## 2. Shared Mutable State Inventory (Baseline)

| Location | Shared State | Lock Type | Concurrency Hazards Observed |
|---|---|---|---|
| `nine-agent-core` | `sessions: RwLock<HashMap<String, SessionState>>` | `tokio::sync::RwLock` | Unprotected against `switch_session` overwriting in-flight RAM state from SQLite |
| `nine-agent-core` | `active_session_id: RwLock<String>` | `tokio::sync::RwLock` | **P0 Global Mutable Cursor**: `run_turn`, `check_approval`, `compact_history`, `estimate_context_tokens`, and `handle_ws` all read/write this shared pointer, causing cross-session races between PC and Smartphone |
| `nine-agent-core` | `turn_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>` | `tokio::sync::Mutex` | Used only by `run_turn`; bypassed by `switch_session`, `delete_session`, `compact_history`, `resume_session`; entries never pruned on delete |
| `nine-agent-core` | `pending_approvals: Mutex<HashMap<String, oneshot::Sender>>` | `tokio::sync::Mutex` | Not keyed/associated with `session_id`; no timeout/expiration; orphaned on disconnect/delete |
| `nine-agent-core` | `approval_mode` & `always_approved` | `tokio::sync::RwLock` | Runtime-global across sessions |
| `nine-agent-core` | `events_tx: broadcast::Sender<AgentEvent>` (cap 512) | Lock-free ring | **P0 Silent Lag Death**: WS `while let Ok(ev) = rx.recv().await` terminates permanently on `RecvError::Lagged` without closing WS or resyncing |
| `nine-memory` | `conn: Arc<Mutex<Connection>>` | `std::sync::Mutex` | No `PRAGMA busy_timeout`; `.lock().unwrap()` panics on poison; blocking SQLite inside async paths |
| `nine-tools` | `CheckpointStack.items` | `std::sync::Mutex` | `.lock().unwrap()` poison panic; not persisted to SQLite; global across sessions |
| `nine-tools` | `BrowserManager.inner` | `tokio::sync::Mutex` | `BrowserNavigateTool` releases lock then re-locks and `.unwrap()`s |
| `nine-tools` | `McpManager.conns` | `tokio::sync::Mutex` | Lock held across 15s RPC; TOCTOU `.unwrap()` in `list_tools`/`call_tool` |

## 3. Event Flow & Persistence Paths (Baseline)

```text
[PC Browser / Mobile PWA] ──WS {action:"send", text, session_id}──▶ handle_ws()
   │                                                                     │
   │                                           (RACE!) switch_session() ─┘
   │                                                   run_turn() ──▶ active_session_id (GLOBAL!)
   │                                                       │
   │                                                       ├──▶ LlmClient::chat_stream() (HTTP SSE, no cancel)
   │                                                       ├──▶ ToolRegistry::get() -> tool.execute() (no resource lock)
   │                                                       ├──▶ broadcast::channel(512) ──▶ WS send_task (DIES ON LAGGED!)
   │                                                       └──▶ persist_session() ──▶ let _ = session_save() (SWALLOWED!)
```

## 4. Target v0.2.0 Architecture Additions

1. **New Crate `nine-context`**: Dedicated `ContextManager` with structured summary (`StructuredSummary`), atomic tool-call grouping, CJK-aware conservative token budgeting (60%/75%/90% thresholds), original-message archiving & retrieval, LLM summarization + deterministic non-recursive fallback.
2. **Explicit `TurnRequest` & Per-Session Isolation (`nine-agent-core`)**: Eliminate reliance on `active_session_id` for execution; propagate explicit `session_id` and `turn_id`; add `TurnLifecycle` state machine, `CancellationToken`, workspace/desktop resource locks separated from session locks, and session-scoped approval management with TTL.
3. **Typed Errors & Resilient SQLite (`nine-memory`)**: `MemoryError` enum, `PRAGMA busy_timeout = 5000`, schema migration with automatic pre-migration backup (`schema_version`), archived raw messages & turn status tables, rich memory metadata/scopes/dedup/superseding.
4. **Sequenced Event Log & Reliable WebSocket (`nine-protocol`, `nine-agent-core`, `nine-web`)**: Monotonic `seq`, replay ring buffer, explicit `Lagged` recovery (`ResyncRequired` + replay/snapshot), WS ping/pong heartbeat, delta coalescing, PC/Mobile state resync on reconnect.
5. **Dynamic Tool Registry (`nine-tools`)**: Tool categories (`Core/Memory/Filesystem/Git/Shell/Browser/Desktop/Research/MCP/NineCore/Maker`), execution modes (`Chat/Coding/Research/Desktop/Maker/Maintenance/Auto`), deterministic task routing, on-demand `search_tools` / `enable_tool_category`, cached schemas.
6. **Backend Abstraction (`nine-core-client`)**: `InferenceBackend` trait (`NineCoreBackend`, `OpenAICompatibleBackend`, `MockBackend`), `BackendCapabilities`, cancellation-aware streaming, safe profile-switching preserving active model path, hysteresis/cooldown policy.
7. **Observability (`tracing` + `doctor`)**: Structured logs with secret redaction, rotating file log, expanded `nine-agent doctor`.
