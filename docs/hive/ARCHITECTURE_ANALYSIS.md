# PROJECT SEPT — HIVE: Phase 1 Architecture Analysis & Phase 2 Survey (`2026-12-22`)

## 1. Current 9-Crate Topology Audit

| Crate | Verified Responsibility | HIVE Integration Decision |
|---|---|---|
| `nine-protocol` | Contracts (`TurnRequest`, `TurnState`, `ExecutionMode`, `ToolCategory`, `SideEffectClass`, `EventEnvelope`, `AgentEvent`, `PendingApprovalInfo`, `NineError`) | Keep intact; reuse `TurnState`, `SideEffectClass`, `ToolCategory`, `ToolOutput` |
| `nine-memory` | SQLite WAL + FTS5 (`memories`, `rag_*`, `sessions`, `turn_runs`, `checkpoints`, `experiences`) | Reuse for Librarian verified knowledge/experience persistence only (never unverified guesses) |
| `nine-context` | `ContextManager`, `StructuredSummary`, 60/75/90% budget, dynamic allocation, atomic `tool_calls` grouping | Reuse token estimator (`estimate_text_tokens` / `estimate_message_tokens`) for per-agent context budgets |
| `nine-core-client` | `InferenceBackend` trait, SSE streaming, `NineCoreBackend`, `InferencePolicy`, auxiliary endpoints | Share ONE `Arc<dyn InferenceBackend>` across all HIVE agents (zero duplicate model loading) |
| `nine-tools` | 101 native tools incl. multi-transport `McpManager` (`stdio` + `Streamable HTTP`), `creative_tools` (Unity/VRChat/HF/Vision/OSC), `blender_tools`, `web_search`, `skills` | Gate tool access per agent via explicit permission subsetting & parallel-safety tags |
| `nine-agent-core` | `AgentRuntime`, `EventHub` (seq + replay), per-session locks, `ResourceLocks` (`workspace_fs`, `desktop`, `browser`), TTL approvals, `SeptProfile` | **Host `pub mod hive;` here** (`types`, `governor`, `scheduler`, `dag`, `workspace`, `protocol`, `runtime`) — avoids adding a 10th crate and prevents circular deps |
| `nine-tui` | Ratatui TUI with seq dedup & cancellation | Keep compatible; no breaking changes |
| `nine-web` | Axum Desktop (`:9195`) + Mobile PWA (`:9196`), WS coalescer/replay, Sept/Search/Integrations routes | Mount standalone `hive_routes.rs` (`/api/hive/*`) + compact Agent Team / Task Graph / Artifact / Resource panel |
| `nine-cli` | Clap CLI, redacted logs, `doctor` | Keep compatible; single-agent mode remains default |

## 2. Verified `NINE-Core` Inference Baseline (Live Measured)

- Model: `Muse-Glimmer-1.5-30B-INT4-Q4_K` (`BALANCED` profile)
- Concurrency: **`parallel = 1`**, `ctx = 32768`, `kv_global = q4_1`, `kv_swa = f16`, `dflash = True (n=8)`
- Vision: `use_vision = false` (`mmproj` on disk; previously verified under `VISION` profile at `ctx=8192`)
- Auxiliary: `all-MiniLM-L6-v2` embeddings (384-dim, zero CUDA VRAM)

### Key Scheduling Consequence
Because `NINE-Core` executes **one active decode slot at a time (`parallel = 1`)**, spawning parallel LLM requests naively causes KV thrashing and timeouts. HIVE solves this with:
1. **Single-flight Priority Time-Sliced `InferenceScheduler`** sharing the single `Arc<dyn InferenceBackend>` (priority: `UserInteractive > Orchestrator > Verifier > Worker > Background`).
2. **Concurrent External Tool Lanes**: inference slot is acquired ONLY during the LLM call and released immediately before executing Web/HF/GitHub/Blender/Unity/test/file tools, so tool wait overlaps with another agent's inference.
3. **No Continuous Batching / Multi-Model Forced On**: `NINE-Core` currently runs `parallel=1`; HIVE does not pretend unsupported batching features are active.

## 3. Existing Defenses & Gaps Identified

- **Strengths**: Explicit `session_id` isolation, zero global lock held during LLM streaming, `CancellationToken` propagation, `ResourceLocks` (`workspace_fs`, `desktop`, `browser`), atomic `tool_calls` grouping, reasoning-only premature completion guard, `EventHub` replay buffer, SQLite crash recovery (`Interrupted` without auto-replaying side effects).
- **Gaps HIVE Fills**:
  - No dynamic subagent manager / role-scoped isolated contexts.
  - No explicit `TaskDag` with cycle/deadlock detection & partial-artifact reuse.
  - No structured inter-agent message protocol (`TaskAssignment`, `ReviewResult`, `RevisionRequest`, etc.).
  - No per-agent `ResourceGovernor` or permission subsetting ceiling.
  - No `blender_scene:<name>` / `unity_project:<hash>` domain resource locks beyond global `workspace_fs`.
  - No independent `Worker -> Reviewer / QA -> RevisionRequest` workflow with pre-locked `acceptance_criteria`.
  - No UI visualization of agent teams, task DAGs, artifacts, or inference queue depth.

## 4. Phase 2 Public Framework Survey Summary

Compiled strictly from public documentation/READMEs/papers (`OpenAI Agents SDK`, `LangGraph`, `AutoGen`, `CrewAI`, `Semantic Kernel`, `MetaGPT`, `OpenHands`, plus publicly documented features of `Codex`, `Claude Code`, and `Google Antigravity`; no speculation on private internals):

| Pattern Adopted for HIVE | Public Inspiration | Why It Fits `parallel=1` Local Rust |
|---|---|---|
| Single-flight inference actor + concurrent tool lanes | AutoGen `SingleThreadedAgentRuntime`, OpenAI `parallel_tool_calls`, Codex `max_threads` | Eliminates GPU OOM & KV contention while overlapping I/O |
| Depth-bounded subagent-as-tool (isolated context, concise return) | OpenAI `Agent.as_tool()`, Claude Code Subagents, Codex `max_depth=1`, Antigravity `invoke_subagent` | Avoids GroupChat chatter that explodes prefill/decode tokens |
| Artifact-handle passing (`ArtifactId` + SHA-256) | MetaGPT `cause_by`, CrewAI `output_file`, LangGraph typed state | Zero giant blobs copied across agent messages |
| Deterministic `TaskDag` over LLM routers | LangGraph `StateGraph`, CrewAI `Flows`, AutoGen `GraphFlow` | Zero extra router LLM calls per step; cycle/deadlock verifiable |
| Slot-releasing HITL gates | LangGraph `interrupt()`, OpenAI `RunState`, OpenHands risk policy | Never stalls the single LLM slot waiting on human approval |
| Read-only default + per-domain write locks / single-writer | Codex file ownership, Claude Code `worktree`, Antigravity `inherit`/`branch` | Prevents conflicting edits in source code, Blender, and Unity |
| Deterministic loop/budget/cancel guards | OpenHands `StuckDetector`, AutoGen `CancellationToken`, MetaGPT `CostManager` | Prevents stuck workers from starving `parallel=1` |
| Independent Reviewer + mechanical verification | SOP role separation (`MetaGPT`) + external evaluators | Honest mitigation for same-model self-evaluation bias |

## 5. Phased Implementation Plan (Independent Commits on `feat/hive-v1`)

1. **Stage 1**: `hive/{mod,types,governor,scheduler}.rs` — Lifecycle state machine, 13 roles, `AgentProfile`, permission subsetting, `ResourceGovernor`, `InferenceScheduler`, `HiveExecutionMode`.
2. **Stage 2**: `hive/{dag,workspace,protocol}.rs` — `TaskDag` (Kahn cycle check, deadlock check, replanning, checkpoint JSON), `SharedWorkspace` (content-addressed SHA-256 artifacts), structured `HiveMessage` bus with dedup.
3. **Stage 3**: `hive/runtime.rs` — `HiveRuntime` with concurrent DAG fan-out, per-domain resource locks (`workspace_fs`, `blender_scene`, `unity_project`), isolated context execution, reasoning-only guard, independent review/revision loop, cancellation propagation.
4. **Stage 4–6**: `.ael/spec/hive.k`, `nine-agent-core/src/lib.rs` hook, `nine-web/src/hive_routes.rs` + compact UI panel, unit/integration tests, real Benchmarks A–F (comparing Single vs Sequential Cooperative vs Parallel-Tool Cooperative), and Hard-Roast Review.
