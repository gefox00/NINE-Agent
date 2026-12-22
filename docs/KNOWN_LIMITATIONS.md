# Known Limitations (v0.2.0 / `main` — Sept v1.0 + HIVE v1)

This document intentionally lists verified limitations and trade-offs rather than hiding them.

1. **Token Estimation Fallback (`is_estimated = true`)**:
   - Project NINE-Core now exposes `POST /nine/tokenize`, which returns exact token counts when `llama-server` is `ready`. When unloaded or connecting to a generic OpenAI backend, `nine-context` falls back to its conservative CJK-aware heuristic (~3.2 ASCII chars/tok, ~1.15 CJK chars/tok) and explicitly marks `is_estimated = true`.

2. **Single-Slot LLM Serialization on Project NINE-Core**:
   - While NINE-Agent v0.2.0 fully isolates concurrent sessions (Desktop + Mobile) at the Rust runtime and lock layers, Project NINE-Core currently runs llama.cpp with `--parallel 1`. Concurrent LLM inference requests therefore queue inside NINE-Core's single slot until R7 is implemented.

3. **Disconnected Windows Desktop Session (`WinDisc`)**:
   - On Windows, Win32 GDI `BitBlt` cannot capture the screen when the desktop session is locked, logged out, or disconnected via RDP. `pc_screenshot` catches null handles and returns an explicit `ToolOutput::err(...)` without leaking GDI resources or panicking.

4. **File Checkpoints Undo Scope**:
   - `/undo` (`POST /api/undo`) reverses workspace file edits performed by `write_file`, `edit_file`, and `apply_patch`.
   - External or OS-level side effects from `run_command`, `pc_*`, `browser_*`, and `mcp_call_tool` cannot be undone automatically. They are explicitly classified via `SideEffectClass` and recorded in `turn_runs.executed_side_effects` for post-crash auditability.

5. **LAN HTTP Transport for Smartphone PWA**:
   - The embedded smartphone server serves HTTP over local Wi-Fi with constant-time token + `HttpOnly; SameSite=Lax` cookie authentication. It is intended strictly for trusted private LANs or VPN/Tailscale tunnels — do NOT expose port 9196 directly to the public internet without a TLS reverse proxy.

6. **EventHub Replay Window Bounds**:
   - `EventHub` buffers the most recent 2,048 sequenced events in RAM. If a disconnected client falls more than 2,048 events behind, `nine-web` sends `AgentEvent::ResyncRequired`, prompting the Web/Mobile UI to reload the full authoritative snapshot from `GET /api/sessions/{id}`.

7. **Neural Embedding Language Coverage & Optional Analyzers**:
   - `NINE-Core` serves **384-dim `all-MiniLM-L6-v2`** embeddings on **Intel AI Boost NPU** (fallback OpenVINO CPU / ONNX Runtime CPU, **0 MiB CUDA VRAM**). 100-query evaluation (`rag_eval_100.py`) showed 256-dim feature hashing gives only **0.08** JP→EN Recall@5 (demoted to offline fallback), whereas NPU MiniLM + adaptive reranking hits **0.88** overall / **0.80** JP→EN Recall@5. Live K22 concurrent impact is verified (`-1.46%` decode impact on NPU vs `-3.15%` on CPU). **No Intel iGPU** is exposed to OpenVINO on this desktop Core Ultra 9 285K SKU (`Unsupported`). No cross-encoder reranker or local OCR engine (`rapidocr`/`tesseract`) is installed (`cross_encoder_loaded: false`, `ocr_available: false`).
   - `.step`/`.stp`/`.dxf` full CAD geometry parsing requires optional `OCCT`/`cadquery`/`ezdxf`; `tree-sitter` AST bindings are optional (structural line parser is active).
   - **Vision `max_tokens` & VRAM**: `Muse-Glimmer-1.5` emits `reasoning_content` tokens before JSON output (truncating at `max_tokens=256`; callers should allocate `>= 1024`). Under `VISION` (`ctx=8192`, `mmproj`), GPU0 had only **`511 MiB` free** (`15,551 / 16,376 MiB`).
   - `save_blender_analysis_bundle()` currently writes 6 files (`scene/geometry/materials/skeleton/animations.json`, `summary.md`) without `proportions/dependencies/validation.json` or auto `renders/`. High-fluff presets (`ruff_scale >= 1.24`) in `procedural-character-modeling` show a minor neck collar ridge queued for Cycle 4.

8. **Dynamic Tool Classification Heuristic**:
   - `ExecutionMode::Auto` uses a fast zero-LLM-cost Japanese/English keyword & length classifier to avoid adding extra LLM latency on small turns. Unusual prompts that do not mention tool domains can either call `tool_search` + `tool_enable_category` mid-turn or switch to an explicit mode (`coding`, `research`, `desktop`, `maker`, `all_tools`).

9. **External Blender CLI Prerequisite for 3D Maker Tools**:
   - `blender_*` tools execute the user's separately installed Blender binary in headless mode (`blender -b`). They require a local Blender installation and intentionally bundle zero GPL-3.0 Blender code.

10. **HIVE Multi-Agent Known Gaps (`docs/hive/HARD_ROAST_REVIEW.md`)**:
   - **Review barrier race (`HR-HIVE-01`)**: In parallel verifier waves (`review` + `qa`), the first `REVISE` currently re-readies the target worker task before sibling verifiers finish.
   - **Dependency brief truncation (`HR-HIVE-02`)**: `build_dependency_brief()` clips upstream outputs at `1,200` chars; downstream agents lack a `hive_read_artifact` tool to pull full text/URLs.
   - **Single-slot serialization**: With `NINE-Core --parallel 1`, multi-agent LLM turns serialize on one slot; parallelism mainly benefits I/O-heavy tool lanes (Web/SearXNG, headless Blender, file reads).
   - **AEL CLI absent (`HR-HIVE-05`)**: `.ael/spec/hive.k` and `.ael/spec/*.k` were matched to repo conventions manually because the `ael` CLI is not installed locally.

11. **Creative Toolchain & VCC Guard Limitations (`docs/integrations/HARD_ROAST_REVIEW.md`)**:
   - **Fail-open VCC lookup (`HR-HIVE-03`)**: `read_vcc_user_projects()` in `creative_tools.rs` returns `Vec::new()` when `LOCALAPPDATA` or VCC settings JSON cannot be read; fail-closed hardening is queued.
   - **Unverified live integrations**: Interactive `unity-mcp` Editor plugins, live VRChat SDK / NDMF compilation, and live VRChat OSC client reception are not yet verified (Unity runs via isolated `-batchmode`).
   - **Raw GLB accessor bounds**: `pipeline_validate_asset` reports raw local accessor bounds without folding node world transforms; use `scripts/ez8_readonly_qa.py --blender-mode` for world-space checks.
   - **WSL2 mirrored Docker loopback**: On WSL2 `networkingMode=mirrored`, `nine-searxng` host port `127.0.0.1:18080` may time out; `web_search.rs` automatically falls back to `docker exec`.

12. **Organic Modeling Backends (`docs/modeling/BENCHMARK_REPORT.md`)**:
   - **Live LLM run pending (`HR-MODEL-01`)**: `NINE-Core` (`:9191`) was stopped during backend integration; live `Muse-Glimmer-1.5` tool-selection/retry rates with the 3 new `modeling_*` tools remain unmeasured.
   - **`sand3d` `bpy` isolation & voxel count (`HR-MODEL-02`)**: Direct import inside Steam Blender `5.3.1` emits `SRNA 'Object'` errors, so `sand3d==1.8.0` runs inside `.nine-agent/venvs/sand3d/` (`bpy 5.2.6 LTS`). Tight `blend(r=12)` voxelization produces `371,202` tris on a full fox mesh without decimation.
   - **Mode D tail polish bug (`HR-MODEL-03`)**: Workbench rendered the Hybrid tail all-white due to GLB re-import material-index handling.
   - **Out-of-tree GPL-3.0 prerequisite (`HR-MODEL-06`)**: `blender-agent-bridge` is gitignored; users clone it per `docs/modeling/INSTALLATION.md`.
