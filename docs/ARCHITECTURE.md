# Project NINE-Agent Architecture (v0.2.0 / `feat/v0.3.0-integration`)

## 1. Design Philosophy

Project NINE-Agent is a **Windows-native, Local-First Rust AI Agent Workspace** built to collaborate with **Project NINE-Core** (and any OpenAI-compatible inference server such as LM Studio, llama.cpp server, vLLM, or SGLang).

Core architectural invariants enforced across the workspace:

1. **Explicit Session Isolation**: Turn execution never resolves its target from a shared mutable UI `active_session_id`. Every execution path accepts an explicit `TurnRequest { session_id, turn_id, user_input, client_id, execution_mode, ... }`.
2. **Zero Global Locks Across I/O**: No session map lock or SQLite lock is ever held across LLM HTTP streaming, tool execution, or user approval waits.
3. **Structured, Non-Destructive Context Management**: Older history is archived verbatim in SQLite before compaction and summarized into a versioned `StructuredSummary` that tracks spec revisions and rejected alternatives without splitting `assistant(tool_calls)` / `tool` pairs.
4. **Observable Failures**: Persistence failures emit `AgentEvent::PersistenceFailed`, flag `session.unsaved = true`, and surface in CLI/TUI/Web/Mobile UIs instead of being swallowed.
5. **Resilient Real-Time Event Streaming**: `EventHub` attaches monotonic sequence numbers (`seq`) and a 2,048-event replay ring buffer; WebSocket and TUI subscribers recover from `RecvError::Lagged` without dying.

---

## 2. Workspace Crate Topology (9 Crates)

```
┌─────────────────────────────────────────────────────────────────────────┐
│                             nine-cli (bin)                              │
│   CLI Entrypoint • Tracing Rotating JSON Logs (Redacted) • Doctor       │
└──────────────┬────────────────────────┬───────────────────────┬─────────┘
               │                        │                       │
      ┌────────▼────────┐      ┌────────▼────────┐     ┌────────▼────────┐
      │    nine-tui     │      │    nine-web     │     │   Headless Run  │
      │ Ratatui TUI     │      │ Axum Desktop    │     │  / Single Turn  │
      │ RAII Guard      │      │ + Mobile PWA    │     │                 │
      │ Seq Dedup       │      │ WS Coalescer    │     │                 │
      └────────┬────────┘      └────────┬────────┘     └────────┬────────┘
               └────────────────────────┼───────────────────────┘
                                        │
                              ┌─────────▼─────────┐
                              │  nine-agent-core  │
                              │  • AgentRuntime   │
                              │  • EventHub (seq) │
                              │  • Session Locks  │
                              │  • Resource Locks │
                              │  • Approvals TTL  │
                              │  • Turn Lifecycle │
                              └─┬─────┬─────┬───┬─┘
                                │     │     │   │
           ┌────────────────────┘     │     │   └────────────────────┐
           ▼                          ▼     ▼                        ▼
   ┌───────────────┐        ┌──────────────┐ ┌────────────────┐ ┌─────────────────┐
   │  nine-tools   │        │ nine-context │ │nine-core-client│ │   nine-memory   │
   │ 53 Rust Tools │        │ Budget 60/75 │ │ InferenceBackend│ │ SQLite WAL+FTS5 │
   │ Dynamic Mode  │        │  /90% Policy │ │ NineCoreBackend│ │ Schema v1->v2->v3│
   │ Blender/RAG/FI│        │ Structured   │ │ Multimodal Img │ │ Pre-Mig Backup  │
   │ Checkpoints   │        │  Summary     │ │ Policy Cooldown│ │ RAG/Archives    │
   └───────┬───────┘        └──────┬───────┘ └───────┬────────┘ └────────┬────────┘
           └───────────────────────┴────────┬────────┴───────────────────┘
                                            ▼
                                  ┌───────────────────┐
                                  │   nine-protocol   │
                                  │ Shared Types,     │
                                  │ TurnState, Events,│
                                  │ NineError, Scopes │
                                  └───────────────────┘
```

### Crate Responsibilities

| Crate | Purpose |
|---|---|
| `nine-protocol` | Pure data contracts: `TurnRequest`, `TurnState`, `ExecutionMode`, `ToolCategory`, `SideEffectClass`, `EventEnvelope`, `AgentEvent`, `PendingApprovalInfo`, `MemoryScope`, `MemoryEntry`, `TurnRunRecord`, `BackendCapabilities`, `TokenBudgetReport`, `NineError`. |
| `nine-memory` | SQLite WAL persistence (`AgentStore`), `PRAGMA busy_timeout = 5000`, exponential retry on `SQLITE_BUSY`/`LOCKED`, pre-migration backups (`schema v1 -> v2 -> v3`), `memories` + FTS5 + Japanese LIKE fallback, Hybrid RAG (`rag_documents`, `rag_chunks`, `rag_chunks_fts` in `rag.rs`), `sessions`, `archived_messages`, `turn_runs`, `checkpoints`, and `integrity_check()`. |
| `nine-context` | `ContextManager`, `StructuredSummary` (versioned, tracking spec revisions & rejected alternatives), atomic `tool_calls` grouping, CJK-aware conservative token estimator, 60%/75%/90% budget evaluator, large tool output archiving, non-recursive LLM summarization with deterministic fallback. |
| `nine-core-client` | `InferenceBackend` trait (`NineCoreBackend`, `OpenAICompatibleBackend`, `MockInferenceBackend`), cancellation-aware SSE streaming, model-preserving NINE-Core profile switching, `InferencePolicy` (cooldown & hysteresis), XML tool-call fallback parser. |
| `nine-tools` | 53 built-in Rust tools across 11 categories (including 7 MIT clean-room Blender 3D Maker tools in `blender_tools.rs`, 6 Hybrid RAG/Web Research tools in `rag_tools.rs`, and `analyze_file`/`learn_file` in `file_intel.rs`), `ToolRegistry` with deterministic `BTreeMap` ordering, `Arc`-cached schema subsets, `ExecutionMode` dynamic selection, durable `CheckpointStack`, Win32 PC-Use (safe null-checked GDI/Clipboard), pure-Rust CDP browser driver, and MCP stdio manager. |
| `nine-agent-core` | `AgentRuntime` orchestration: per-session turn locks, independent `ResourceLocks` (`workspace_fs`, `desktop`, `browser`), `EventHub` sequenced broadcast + 2048-event replay ring, `CancellationToken` lifecycle + `cancel_all_turns()`, crash recovery (`Interrupted`), session-bound single-use TTL approvals (`interactive_approvals`), `/rag` command & budget-capped RAG prompt injection. |
| `nine-web` | Axum Desktop Web IDE (`127.0.0.1:9195`) and Smartphone PWA (`0.0.0.0:9196`), constant-time token/cookie auth + QR code, offline XSS-safe GFM `markdown.js`, collapsible `<details>` tool logs, cross-device `/api/approvals`, `/api/rag/*` (+ `/export`), `/api/files/*`, multi-format `/api/artifacts/{filename}`, auth-protected kill switch (`/api/system/{cancel-all,shutdown}`) with graceful Axum shutdown, fluid responsive CSS, `DeltaCoalescer`, `RecvError::Lagged` replay / `ResyncRequired`, 20s WS ping heartbeat, strictly read-only `GET /api/sessions/{id}`. |
| `nine-tui` | Ratatui terminal UI with RAII `TerminalGuard`, `TryRecvError::Lagged` recovery, seq deduplication, `Ctrl+X` turn cancellation, `Shift+Enter` / `Ctrl+J` multiline input, and `AtomicBool`-guarded background telemetry polling. |
| `nine-cli` | Clap CLI (`tui`, `web`, `mobile`, `run`, `doctor`), redacted daily-rotating JSON tracing logs, and expanded `doctor` health checks (backend, SQLite integrity, MCP, disk space, interrupted runs, recent errors). |

---

## 3. Event & Concurrency Data Flow

1. A client (Desktop WS, Mobile WS, TUI, or CLI `run`) submits `TurnRequest { session_id, user_input, client_id, execution_mode }`.
2. `AgentRuntime::run_turn_request` acquires ONLY the per-session mutex `session_locks[session_id]`. Other sessions execute concurrently without blocking.
3. A fresh `CancellationToken` is registered in `active_cancels[session_id]` and a `TurnRunRecord` (`Running`) is persisted to SQLite `turn_runs`.
4. Dynamic tool categories are selected via `ToolRegistry::select_categories(mode, user_input, enabled_categories)` and fetched from the `Arc` schema cache.
5. `ContextManager::evaluate_budget` checks 60% / 75% / 90% thresholds and archives oversized tool outputs or compacts older turns non-destructively before building the prompt.
6. The LLM request streams with zero runtime locks held. Chunks emit `ContentDelta` / `ReasoningDelta` through `EventHub` (assigned monotonic `seq`).
7. When a tool call requires side effects, `AgentRuntime` checks `ApprovalMode` (session-scoped TTL approval if required), acquires only the relevant `ResourceLocks` mutex (`workspace_fs`, `desktop`, or `browser`), records the side effect in `turn_runs`, and invokes `tool.execute_cancellable(...)`.
8. Upon completion or cancellation, `turn_runs` is updated, `persist_session` writes atomically to SQLite (emitting `PersistenceFailed` and setting `unsaved = true` on error), and `TurnCompleted` / `TurnCancelled` is emitted as a critical event.
