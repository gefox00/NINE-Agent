# Known Limitations (v0.2.0 / `feat/v0.3.0-integration`)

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
   - `NINE-Core` now serves **384-dim `all-MiniLM-L6-v2`** embeddings on **Intel AI Boost NPU** (fallback OpenVINO CPU / ONNX Runtime CPU, **0 MiB CUDA VRAM**). Because `all-MiniLM-L6-v2` is English/code-trained (`multilingual: false`), Japanese retrieval relies on the fused 256-dim CJK bigram/trigram + SQLite FTS5 RRF channels. No cross-encoder reranker or local OCR engine (`rapidocr`/`tesseract`) is installed (`cross_encoder_loaded: false`, `ocr_available: false`).
   - `.step`/`.stp`/`.dxf` full CAD geometry parsing requires optional `OCCT`/`cadquery`/`ezdxf`; `tree-sitter` AST bindings are optional (structural line parser is active).
   - Concurrent `K12` main-LLM impact benchmark (simultaneous `llama-server` decode + NPU embedding bursts) remains unmeasured while `llama-server` is unloaded.

8. **Dynamic Tool Classification Heuristic**:
   - `ExecutionMode::Auto` uses a fast zero-LLM-cost Japanese/English keyword & length classifier to avoid adding extra LLM latency on small turns. Unusual prompts that do not mention tool domains can either call `tool_search` + `tool_enable_category` mid-turn or switch to an explicit mode (`coding`, `research`, `desktop`, `maker`, `all_tools`).

9. **External Blender CLI Prerequisite for 3D Maker Tools**:
   - `blender_*` tools execute the user's separately installed Blender binary in headless mode (`blender -b`). They require a local Blender installation and intentionally bundle zero GPL-3.0 Blender code.
