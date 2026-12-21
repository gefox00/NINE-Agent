# Known Limitations (v0.2.0 / `feat/v0.3.0-integration`)

This document intentionally lists verified limitations and trade-offs rather than hiding them.

1. **Conservative Token Estimation (`is_estimated = true`)**:
   - Local GGUF models use model-specific vocabularies and Project NINE-Core does not currently expose a `/tokenize` proxy endpoint (see `docs/NINE_CORE_REQUIREMENTS.md` R3).
   - `nine-context` uses a CJK-aware conservative heuristic (~3.2 ASCII chars/tok, ~1.15 CJK chars/tok). Budget alerts may trigger slightly earlier than the true tokenizer limit, which is intentionally preferred over silent context overflow.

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

7. **No Neural Embedding Backend (Local Hybrid RAG Available)**:
   - Persistent `memories` retrieval uses scoped SQLite FTS5 BM25 + Japanese-safe `LIKE` fallback + token-budgeted pinned injection.
   - Document collections (`rag_documents` / `rag_chunks`) add a zero-dependency 256-dim L2-normalized local hash-projected CJK bigram/trigram + ASCII vector combined with FTS5 BM25. Neural semantic embeddings remain deferred until an on-device embedding backend (e.g., Intel NPU / OpenVINO in NINE-Core) provides measurable recall gains without CPU/VRAM contention.

8. **Dynamic Tool Classification Heuristic**:
   - `ExecutionMode::Auto` uses a fast zero-LLM-cost Japanese/English keyword & length classifier to avoid adding extra LLM latency on small turns. Unusual prompts that do not mention tool domains can either call `tool_search` + `tool_enable_category` mid-turn or switch to an explicit mode (`coding`, `research`, `desktop`, `maker`, `all_tools`).

9. **External Blender CLI Prerequisite for 3D Maker Tools**:
   - `blender_*` tools execute the user's separately installed Blender binary in headless mode (`blender -b`). They require a local Blender installation and intentionally bundle zero GPL-3.0 Blender code.
