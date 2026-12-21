# Project NINE-Agent Architecture (Sept v1.0 / `feat/v0.3.0-integration`)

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
   │ 83 Rust Tools │        │ Budget 60/75 │ │ InferenceBackend│ │ SQLite WAL+FTS5 │
   │ Analyzers/Skil│        │  /90% Policy │ │ Embed/Rerank/Tok│ │ Schema v1->v4   │
   │ Eval/Blender  │        │ Dyn Alloc %  │ │ Policy Cooldown │ │ RRF/Exp/Sources │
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
| `nine-memory` | SQLite WAL persistence (`AgentStore`), schema v1→v4 migrations with `.bak_v*` backups, `memories` (`MemoryLayer`, `memory_update`, `memory_forget`, `memory_conflicts`), Hybrid RRF RAG (`knowledge.rs`: `rag_sources`, `rag_revisions`, `rag_entities`, `rag_relations`, `rag_chunk_embeddings`, cascading delete, `<untrusted_reference>` wrapping), `experiences` (`experience.rs`), `attachments_registry`, `sessions`, `archived_messages`, `turn_runs`, `checkpoints`. |
| `nine-context` | `ContextManager`, `StructuredSummary`, atomic `tool_calls` grouping, CJK-aware conservative token estimator, 60%/75%/90% budget evaluator, dynamic `BudgetAllocation` (10/25/15/20/10/10/10% defaults), large tool output archiving, non-recursive LLM summarization with deterministic fallback. |
| `nine-core-client` | `InferenceBackend` trait, cancellation-aware SSE streaming, model-preserving NINE-Core profile switching, `InferencePolicy`, auxiliary endpoints (`fetch_core_capabilities`, `embed_texts`, `rerank_texts`, `tokenize_count`). |
| `nine-tools` | 83 built-in Rust tools across 11 categories (`analyzers.rs`, `skills.rs`, `evaluation.rs`, `sept_tools.rs`, `blender_tools.rs`, `rag_tools.rs`, `file_intel.rs`, FS/Git/Shell/PC-Use/CDP Browser/MCP), `ToolRegistry` with deterministic `BTreeMap` ordering & `Arc` schema cache. |
| `nine-agent-core` | `AgentRuntime` orchestration + `SeptProfile` (`sept.rs`: display/behavior profile, immutable approval precedence), per-session locks, `ResourceLocks`, `EventHub`, `CancellationToken`, crash recovery, TTL approvals, progressive-disclosure skill/experience/knowledge prompt injection, `/sept` `/skills` `/exp` `/kb` `/attach` slash commands. |
| `nine-web` | Axum Desktop Web IDE (`127.0.0.1:9195`) and Smartphone PWA (`0.0.0.0:9196`), `sept_routes.rs` (streaming 4 MiB chunked uploads, `/api/sept`, `/api/capabilities`, `/api/knowledge*`, `/api/memory/conflicts`, `/api/skills*`, `/api/experiences*`), offline GFM `markdown.js`, collapsible `<details>` tool logs, cross-device approvals, kill switch, WS coalescer + replay. |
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
