# Changelog

All notable changes to Project NINE-Agent are documented in this file.

## [Unreleased] — `feat/organic-modeling-backends` (branched from `main` @ `0a17f6a`)

### Added — SEPT Organic Modeling Backend Integration
- **Out-of-Tree Backends & MIT stdio MCP Adapters**:
  - `scripts/bab_shape_mcp.py` (MIT, 6 tools) wrapping out-of-tree `CallMeJones/blender-agent-bridge` v`0.5.6` (`GPL-3.0-or-later`, zero GPL code bundled) inside headless Blender `5.3.1`.
  - `scripts/sand3d_mcp.py` (MIT, 4 tools) wrapping isolated `Sandflow-ai/sand3d` v`1.8.0` (`Apache-2.0`, `bpy 5.2.6 LTS` venv, 94 public verbs).
  - `scripts/render_glb_workbench.py` shared 5-angle Workbench renderer + welded/raw `bmesh` manifold QA checker.
- **Modeling Backend Router & Clean Room Contract (`crates/nine-tools/src/modeling_router.rs`, `.ael/spec/modeling.k`)**: Added `modeling_backend_status`, `modeling_route_task`, and `modeling_compile_semantic` (total tools: **104**), enforcing `generate`/`reference`/`modify`/`assemble`/`reuse` Clean Room rules and 180s cancellable subprocess execution.
- **Dynamic Skills & RAG Technical Docs**: Added 4 active skills (`organic-modeling`, `procedural-modeling-sand3d`, `modeling-backend-selection`, `mesh-qa`; total: **19** skills, `14` active / `4` validated / `1` draft) and `scripts/ingest_modeling_docs_rag.py` (`collection='modeling_docs'`, 9 docs / 42 chunks).
- **Benchmarks & Docs**: Added `scripts/run_b005_benchmarks.py` and `docs/modeling/{BACKEND_RESEARCH,INSTALLATION,BACKEND_ARCHITECTURE,TOOL_REFERENCE,BENCHMARK_REPORT}.md` + `docs/modeling/mcp.example.json`. Updated `THIRD_PARTY_NOTICES.md`.

## [Unreleased] — `main` (merged from `feat/hive-v1`)

### Added — PROJECT SEPT — HIVE v1 Collaborative Multi-Agent Architecture
- **Core Runtime (`crates/nine-agent-core/src/hive/`)**: Added `types.rs` (13 `AgentRole`s, checked 12-state `AgentState`, strict `PermissionSet::derive_child` intersection, `recommend_hive_mode`), `governor.rs` (immutable `ResourceGovernor`, `$0.00` default cost ceiling), `scheduler.rs` (single-flight priority time-sliced `InferenceScheduler`), `dag.rs` (Kahn cycle/deadlock detection, locked acceptance criteria, revision/checkpoint support), `workspace.rs` (SHA-256 versioned `SharedWorkspace` artifacts), `protocol.rs` (14 typed `HiveMessageKind`s, monotonic `seq`, deduplication), and `runtime.rs` (`HiveRuntime`, isolated contexts, `InferencePermit` dropped before tool execution, `HiveResourceLocks`, parallel read-only `JoinSet`, `Reviewer`/`QA` revision loop, reasoning-only guard, verified-only memory persistence).
- **Live-Benchmark Fixes (`d0b2527`)**: Preserved `prompt_tokens`/`completion_tokens`/`inference_wait_ms`/`tool_wait_ms` on `max_steps` failure, recorded `tools_called` in `AgentSnapshot.metadata`, and disabled tools with a synthesis nudge on the final step.
- **API, CLI, UI & AEL Spec**: Added `crates/nine-web/src/hive_routes.rs` (`/api/hive/*`), `/hive` slash command, Desktop/Mobile HIVE panels, `.ael/spec/hive.k` (10 invariants + `impl.Bind`), and `docs/hive/{ARCHITECTURE_ANALYSIS,BENCHMARKS,HARD_ROAST_REVIEW}.md`.

### Added — Creative Engineering Toolchain Expansion & Inline Media
- **MCP Client Upgrade (`crates/nine-tools/src/mcp_client.rs`)**: Added Streamable HTTP + SSE transports, `"mcpServers"` config alias, secret-redacted error reporting, catalog metadata, and official anonymous Hugging Face MCP template (`docs/integrations/mcp.example.json`).
- **Creative Tools (`crates/nine-tools/src/creative_tools.rs`, total: 101 tools)**: Added Unity/VCC/VRChat/HF/Vision/Pipeline/Mech/OSC tools and 14 new Dynamic Skills (`skills/`, total: 15, `10` active / `5` non-active).
- **Inline Chat Images**: Added `GET /api/workspace-media` with path-traversal rejection and inline rendering in `markdown.js` / `styles.css` / `mobile.css`.
- **Docs**: Added `docs/integrations/{RESEARCH,HARD_ROAST_REVIEW,EZ8_PROPORTION_QA_CHECKLIST}.md` and `scripts/ez8_readonly_qa.py`.

### Added — Free Keyless Web Search Infrastructure (Option C)
- **Unified Search Router (`crates/nine-tools/src/web_search.rs`)**: Added 16-provider router with circuit breaker, backoff, URL dedup, bot-challenge detection, `<untrusted_reference>` wrapping, and honest all-failed reporting. Active free keyless stack: `14/16` providers healthy (`nine-searxng` local Docker + `docker exec` fallback for WSL2 `mirrored` networking + 13 public APIs); `brave` and `tavily` remain optional.
- **Docker & UI**: Added `docker/searxng/{docker-compose.yml,settings.yml.example}`, `scripts/start_searxng.ps1`, `GET /api/search/status`, `GET /api/integrations/status`, and Desktop/Mobile status cards.

### Fixed & Added — Project SEPT Hard Roast, Integration & Production Readiness
- **HR-01 Compressed `.blend` Detection**: Bounded `gzip` + Zstandard (`28 b5 2f fd`) header peek in `NINE-Core/src/core/file_intel.py` (fixed `BLENDER-v402` regex bug) and `NINE-Agent/crates/nine-tools/src/analyzers.rs` (`blend_gzip`, `zstd_or_blend_zstd`). Verified on real Zstd Blender 5.3.1 `Kohaku_RedFox.blend` & `Kohaku_Motions.blend`.
- **HR-02 Unified Blender Discovery, Timeouts & Single-Pass Inspection**: Delegated `discover_blender_exe()` to `blender_tools::find_blender_binary()`, added Windows `taskkill /F /T /PID` timeout cleanup, added 30s timeout to `ffprobe`, added `FileAnalyzer::inspect_and_extract()` single-pass override, extracted shared `resolve_contained_disk_path()` and `enrich_report_with_specialized_analyzer()`, and implemented `save_blender_analysis_bundle()`.
- **HR-03 Structured `KnowledgeArtifact` for 3D Assets**: Eliminated empty-text HTTP 422 on `.blend`/`.glb` across both `LearnFileTool` and `POST /api/files/learn`; verified 6/6 fresh-session SQLite recall on real `Kohaku_RedFox.blend`.
- **HR-04 Authority Separation & HR-06 Honest Labels**: Tagged standalone Core KB responses `authority: "standalone_core"` and `model_weights_modified: false`; renamed Desktop/Mobile UI labels/toasts from `"学習"` to `"知識登録"` / `"登録済"` / `"学習用JSONL"`.
- **HR-05 100-Query Bilingual RAG Evaluation**: Added `scripts/rag_eval_100.py` (`rag_eval_100_results.json`), demoting 256-dim feature hashing (`0.08` JP→EN R@5) to offline fallback; verified OpenVINO NPU `all-MiniLM-L6-v2` + reranker scores **`0.88` R@5 / `0.80` JP→EN / `1.00` synonym**.
- **Clean-Room Procedural Fox Skill & Kohaku Challenge**: Added `skills/procedural-character-modeling/` (Loft/Sweep generator + 5 presets + 5-angle Workbench renderer + automated evaluator), executed Prototype 01 Cycles 1→3 and Test 08 fresh-scene reuse (`white_fox`, `winter_fox`, `seven_tail`, `nine_tail` — all score `100.0`, `0` non-manifold/boundary).
- **Live Isolated K22 & Vision Evaluations**: Executed `NINE-Core/scripts/eval_k22_and_vision.py` on `:9193`: NPU concurrent impact `-1.46%` vs CPU `-3.15%` (`282.2` vs `263.8 t/s`); Vision `max_tokens=1536` achieved **`3/3` strict JSON match** (`max_tokens=256` truncated after reasoning tokens).
- **Documentation**: Added `docs/{HARD_ROAST_AUDIT,DECISIONS,TEST_RESULTS,NEXT_ACTION,BLENDER}.md`, `docs/benchmarks/KOHAKU_CHALLENGE.md`, `STATUS.md`, and updated `README.md`/`AGENTS.md`/`KNOWLEDGE_RESULTS.md`/`MULTIMODAL.md`/`KNOWN_LIMITATIONS.md`/`IMPLEMENTATION_PROGRESS.md`.

### Added — Project NINE / Sept Knowledge & Skill Architecture v1.0
- **Sept Profile (`crates/nine-agent-core/src/sept.rs`)**: Added `.nine-agent/agents/sept/{identity.md,personality.md,instructions.md,preferences.toml}` display/behavior profile with immutable approval precedence, `GET /api/sept`, and `/sept`.
- **Knowledge Base v4 & Hybrid RRF RAG (`crates/nine-memory/src/knowledge.rs`)**: Migrated SQLite schema `v3 -> v4` (with `.bak_v3_*` backup) adding `rag_sources`, `rag_revisions`, `rag_entities`, `rag_relations`, `rag_chunk_embeddings`, `experiences`, and `attachments_registry`. Implemented RRF (`k=60`) fusion across FTS5, 256-dim CJK, optional 384-dim OpenVINO NPU vectors, exact phrase, and entities, mandatory `Citation` output, `<untrusted_reference>` XML prompt-injection wrapping, workspace isolation, and full cascading deletion.
- **Cognitive Memory Layers & Experience Learning (`crates/nine-memory/src/experience.rs`)**: Added `MemoryLayer`, `memory_update`, `memory_forget`, `memory_conflicts`, and `experiences` table with normalized `error_signature` repeated-error detection.
- **Dynamic Skill System & Self-Verification (`crates/nine-tools/src/{skills.rs,evaluation.rs}`)**: Added `skills/<id>/` layout, progressive disclosure, `draft -> active` approval gating, policy-escalation rejection, `.revisions/` rollback, `VerificationLoopState`, and `artifact_{inspect,validate,compare}` + `render_compare`.
- **Streaming Chunked Uploads & Specialized Analyzers (`crates/nine-web/src/sept_routes.rs`, `crates/nine-tools/src/analyzers.rs`)**: Added 4 MiB chunked resumable uploads (up to 128 MiB, streaming FIPS 180-4 SHA-256, magic-byte PE/ELF rejection, async analysis queue), unified `FileAnalyzer` trait (`code_symbol_analyzer`, isolated read-only `blender_readonly_analyzer`, `cad_mesh_analyzer` via `trimesh`, `safe_zip_analyzer`, `media_ffprobe_analyzer`, `image_meta_analyzer`).
- **30 Canonical Agent Tools (Total: 83)**: Added `attachment_*`, `knowledge_*`, `memory_{update,forget,conflicts}`, `skill_*`, `experience_*`, `artifact_*`, `render_compare` plus `/sept`, `/skills`, `/exp`, `/kb`, `/attach` slash commands.
- **Dynamic Budget Allocation (`crates/nine-context`)**: Added `BudgetAllocation` (10/25/15/20/10/10/10% defaults with dynamic slack reallocation).
- **Web IDE / Mobile PWA / TUI Managers**: Added Sept branding, Skill/Experience/Conflict/Capability cards, and `NINE-Core` auxiliary client bindings (`/nine/{capabilities,embeddings,rerank,tokenize}`).
- **NINE-Core Auxiliary Inference**: Added `NINE-Core/src/backends/openvino/embed_service.py` (OpenVINO NPU/CPU + ONNX Runtime CPU persistent worker, LRU cache, zero CUDA VRAM) and `/nine/{capabilities,embeddings,rerank,tokenize}` + `/v1/embeddings` fallback.

### Added
- **Cross-Device Smartphone Approval UI & HTTP API (`8157eab`)**:
  - Added `GET /api/approvals`, `POST /api/approvals/{request_id}`, `DELETE /api/approvals/always/{tool_name}`, and `interactive_approvals` toggle in `nine-web` / `nine-agent-core`.
  - Rebuilt Smartphone PWA approval flow with bottom-sheet prompt, global alert strip, dedicated `🛡 承認` tab, and Desktop sync (including Blender `bpy` script preview).
- **Offline Zero-Dependency GFM Markdown Renderer (`5e95c00`)**:
  - Added XSS-safe `crates/nine-web/assets/markdown.js` supporting streaming unclosed fences, GFM tables, diff coloring, Japanese bold/punctuation preservation, and 1-click Copy with non-HTTPS LAN fallback.
  - Whitelisted `/markdown.js` in `auth_middleware` and integrated across Desktop & Mobile UIs.
- **Collapsible Tool Execution Logs (`5e95c00`)**:
  - Unified Desktop & Mobile tool cards into `<details>` collapsible cards with 1-line arg preview, chevron animation, auto-collapse on success / auto-open on error or artifact, paired history cards, and bulk expand/collapse controls.
- **Clean-Room Rust Blender 3D Maker Tools (`5e95c00`)**:
  - Added 7 `ToolCategory::Maker` tools in `crates/nine-tools/src/blender_tools.rs` (`blender_info`, `blender_execute`, `blender_validate_geometry`, `blender_repair_geometry`, `blender_render`, `blender_export`, `blender_scene_reset`) driving a separately installed Blender CLI executable via `blender -b` (zero GPL-3.0 code copied; see `THIRD_PARTY_NOTICES.md`).
  - Upgraded `/api/artifacts/{filename}` with multi-format MIME types (`.png`, `.jpg`, `.webp`, `.mp4`, `.glb`, `.gltf`, `.stl`, `.ply`, `.obj`, `.blend`) and `?download=1`, plus inline `<video>` and download previews.
- **Local-First SQLite v3 Hybrid RAG (`5e95c00`)**:
  - Added `crates/nine-memory/src/rag.rs` and migrated SQLite schema `v2 -> v3` (with automatic `.bak_v2_*` backup) adding `rag_documents`, `rag_chunks`, and `rag_chunks_fts` with structure-aware chunking, content-hash dedup, and 256-dim L2-normalized CJK bigram/trigram + ASCII hybrid vector + FTS5 BM25 retrieval.
  - Added 6 `ToolCategory::Research` tools in `crates/nine-tools/src/rag_tools.rs` (`web_search`, `rag_ingest_local`, `rag_ingest_web`, `rag_research`, `rag_search`, `rag_manage`; total tools: 51).
  - Wired budget-capped automatic RAG context injection (`max 1,000` tokens, `min_score = 0.25`), `/rag [status|search|clear]` slash command, `/api/rag*` REST endpoints, and PC/Mobile `📚 RAG ナレッジベース` UI panels.

### Changed / Cleaned
- Removed redundant `.clone()` calls and dead JS `resumeSession` helper (`8157eab`).
- Cleaned up `clippy::manual_let_else` in `crates/nine-tools/src/rag_tools.rs`, stale tool-count comment in `crates/nine-tools/src/lib.rs`, and aligned `scripts/check.ps1` with `cargo fmt --all -- --check`.
- Synchronized `README.md`, `AGENTS.md`, `CHANGELOG.md`, and `docs/*.md` with the current implementation.
- **File Attachment, Analysis & Knowledge Learning (`file_intel.rs`, Web/Mobile UI, Multimodal `image_urls`)**:
  - Added `FileAttachment` on `TurnRequest` and optional `image_urls` on `ChatMessage` (OpenAI multimodal `image_url` content array serialization in `nine-core-client`).
  - Added `crates/nine-tools/src/file_intel.rs` supporting code/text/Markdown/CSV/TSV/JSON/HTML, Office OOXML (`.docx`/`.xlsx`/`.pptx` via pure-Rust ZIP + `flate2`), PDF (pure-Rust `FlateDecode` + scanned detection), image dimensions + Vision data URL, and 3D/GGUF header parsing, plus `analyze_file` & `learn_file` tools (total tools: **53**).
  - Upgraded `rag_ingest_local` to parse `.pdf`/`.docx`/`.xlsx`/`.pptx` and added `rag_export_sft_jsonl` (`GET /api/rag/export`).
  - Added `/api/files/{upload,uploads,uploads/{name},analyze,learn}` (36 MiB JSON cap on upload/analyze/learn), WS `attachments` hydration from `.nine-agent/uploads/`, and Desktop/Mobile `📎` attach, D&D, `Ctrl+V` paste, chip bar (`解析`/`学習`/`✕`), and `📄 ファイル学習` / `📤 JSONL` controls.
- **Kill Switch & Fluid Stretch Responsive UIs**:
  - Added `AgentRuntime::cancel_all_turns()`, auth-protected `POST /api/system/cancel-all` and `POST /api/system/shutdown` (`agent_only` | `all`), and `Notify` + `with_graceful_shutdown` across single/mobile/dual Axum servers.
  - Added Desktop header `⏻ 停止` confirmation modal and Mobile header `⏻` button + Control-tab kill card + bottom-sheet modal with post-shutdown overlay.
  - Converted Desktop IDE (`styles.css`) and Mobile PWA (`mobile.css`) to fluid `clamp(...)` / `100dvh` responsive layouts with drawer/multi-column breakpoints.
  - Verified **39/39** workspace tests, `clippy -D warnings` (0 warnings), and release rebuild (`target/release/nine-agent.exe`).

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
