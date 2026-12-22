# Project SEPT — Creative Engineering Toolchain Research (`2026-12-22`)

All candidates were verified directly against the official GitHub REST API, repository manifests/READMEs, Hugging Face Hub docs, npm registry, and an unauthenticated live probe of `https://huggingface.co/mcp` on **2026-12-22**. Unverified features are never assumed to exist.

## 1. Local Environment Baseline (Measured)

| Component | Detected State |
|---|---|
| OS | Windows 11 x64 |
| Unity Editors | `2022.3.22f1` (VRChat LTS) and `6000.3.7f1` (`C:\Program Files\Unity\Hub\Editor\`) |
| Global npm `unity-mcp` | `unity-mcp@1.1.0` (`Artmann/unity-mcp`, MIT) |
| VRChat Creator Companion (VCC) | Installed at `%LOCALAPPDATA%\VRChatCreatorCompanion` (**49 existing projects — strictly read-only**) |
| Cached VPM Packages | `com.vrchat.base` (`3.9.0`–`3.10.6`), `com.vrchat.avatars` (`3.9.0`–`3.10.4`), `com.vrchat.worlds` (`3.10.1`, `3.10.6`), `nadena.dev.ndmf` (`1.10.0`–`1.15.1`), `nadena.dev.modular-avatar` (`1.16.0`–`1.19.3`), `jp.lilxyzw.liltoon` (`2.3.2`–`2.4.1`), `com.anatawa12.avatar-optimizer`, `com.github.kurotu.vrc-quest-tools`, `lyuma.av3emulator`, `vrchat.blackstartx.gesture-manager`, `com.vrmc.univrm` |
| Blender | `Blender 5.3.1` (`C:\Program Files (x86)\Steam\steamapps\common\Blender\blender.exe`) |
| VRCOSC App Data | Present at `%APPDATA%\VRCOSC` |
| Runtimes | `node`, `npx`, `npm`, `uv`, `uvx`, `dotnet`, `python`, `git`, `gh` |
| `NINE-Core` Inference | `Muse-Glimmer-1.5-30B-INT4-Q4_K` (`ctx=32768`, `use_vision=false`, `mmproj` on disk; `VISION` profile previously live-verified `3/3` in `docs/MULTIMODAL.md`) |
| Ez-8 Baseline | `.nine-agent/artifacts/blender_ez8_224140.glb` (`513,136` bytes — kept read-only) |
| Existing `mcp.json` Defect Found | Uses `"mcpServers"` while `mcp_client.rs` only deserialized `"servers"`; `blender.exe --background --python -` is not a JSON-RPC MCP server |

## 2. Candidate Evaluation Matrix

| Candidate | Exists | Stars | Latest Push (UTC) | Release / Tag | License (SPDX) | OS / Unity / VRC | Transport & Auth | Decision |
|---|---|---:|---|---|---|---|---|---|
| [TunaSync-Studio/UnityMCP-VCC](https://github.com/TunaSync-Studio/UnityMCP-VCC) | HTTP 200 | 4 | 2026-11-09 | `v2.6.9` (npm `2.6.10`) | `MIT` | Windows verified; Unity `2022.3.22f1` (Unity 6 out of scope); VRC Avatar/World | stdio ↔ Node ↔ `127.0.0.1` TCP; per-project consent + token file; double-gated `vrc_upload` | **Optional Companion Config** (best MIT VRChat MCP; low adoption & arbitrary C# eval require approval gating) |
| [swax/UnityMCP-VRC](https://github.com/swax/UnityMCP-VRC) | HTTP 200 | 73 | 2026-09-13 | None | **`CC-BY-NC-4.0`** | Windows; Unity `2022.3`–`6`; UdonSharp worlds | stdio ↔ Node ↔ dynamic `127.0.0.1` HTTP + token | **Rejected** (non-commercial `CC-BY-NC-4.0` license conflict with MIT repo; manual install; no releases) |
| [sentfromspacevr/vrchat-agentic-tools](https://github.com/sentfromspacevr/vrchat-agentic-tools) | HTTP 200 | 11 | 2026-03-10 | None (`0.1.0`) | **None** | Editor-only; Unity `2022.3`; VRCFury/Poiyomi guides | In-Unity Streamable HTTP `127.0.0.1:14523/mcp/`; **no auth** | **Rejected** (no license; unauthenticated arbitrary `execute_csharp`; stale since 2026-03) |
| [sandraschi/unity3d-mcp](https://github.com/sandraschi/unity3d-mcp) | HTTP 200 | 7 | 2026-12-22 | Tag `v1.5.1` | `MIT` | Windows; Unity `2019.4+`; VRM/VRC avatar only | Python FastMCP stdio / HTTP `:10831` + Unity `:10835` | **Rejected** (heavy dep stack, doc/code drift, unguarded `vrchat(upload_avatar)` / `authenticate`, no world upload) |
| [dpwgc/vrchat-project-mcp](https://github.com/dpwgc/vrchat-project-mcp) | HTTP 200 | 9 | 2026-08-22 | None (`0.1.0`) | `MIT` | Cross-platform; Unity `2022.3` / `6`; 49 tools incl. MA/VRCFury | In-Unity Streamable HTTP & SSE `:8765`; **no auth + `Access-Control-Allow-Origin: *` + Read-Write default** | **Rejected as-is** (unauthenticated wildcard CORS write access on localhost poses severe local/CSRF risk; Chinese-only UI) |
| [VolcanicArts/VRCOSC](https://github.com/VolcanicArts/VRCOSC) | HTTP 200 | 591 | 2026-12-22 | `2026.807.0` | **`GPL-3.0-only`** | Windows (`net10.0-windows`); desktop OSC router/ChatBox/STT | **Not an MCP server** (OSC/UDP app + C# SDK) | **Not embedded** (GPL-3.0 & non-MCP; interoperate strictly via standard OSC/UDP protocol) |
| [Hugging Face Official MCP](https://huggingface.co/mcp) (`huggingface/hf-mcp-server`) | HTTP 200 (`/server-card`) | 332 | 2026-12-22 | `0.5.8` (live) | `MIT` | Cross-platform remote service | **Streamable HTTP** (`https://huggingface.co/mcp`, MCP `2025-03-26`, stateless JSON); optional OAuth / `HF_TOKEN` | **Adopted (Priority S — Live Verified)** |

### Verified Official Alternatives Evaluated

1. **[CoplayDev/unity-mcp](https://github.com/CoplayDev/unity-mcp)** — 16,893 stars, `MIT`, release `v10.3.0` (`2026-10-04`), pushed `2026-12-22`. Unity `2021.3 LTS → 6.x`, Python `3.10+` (`uvx`), stdio & Streamable HTTP (`http://localhost:8080/mcp`), ~50 general Unity tools. **Recommended optional general Unity MCP companion** when live Editor GUI control is needed.
2. **[IvanMurzak/Unity-MCP](https://github.com/IvanMurzak/Unity-MCP)** — 4,885 stars, `Apache-2.0`, release `2.1.1`. Defaults to cloud relay (`https://ai-game.dev/mcp`, account + 90-day event metadata) — only use **Local** mode (`127.0.0.1`) if ever installed.
3. **[Krekun/vrchat-mcp-osc](https://github.com/Krekun/vrchat-mcp-osc)** — 38 stars, `MIT`, pushed `2026-12-21`. Stdio & Streamable HTTP (Bearer auth + Origin/Host checks) bridging OSC/UDP + OSCQuery. Useful optional runtime alternative to our built-in pure-Rust OSC tools.

## 3. Selected Architecture (Priority S / A / B)

- **Priority S**
  - **MCP Manager Upgrade (`mcp_client.rs`)**: Supports `stdio` **and** `Streamable HTTP` (MCP `2025-03-26` stateless JSON + SSE response framing), `"servers"` / `"mcpServers"` config compatibility, health checks, timeouts, `CancellationToken`, reconnection, secret redaction, **namespaced tool catalog** (`<server>.<tool>`), discovery/search cache, usage/success-rate telemetry, and **ToolRouter**.
  - **Hugging Face Official MCP (`https://huggingface.co/mcp?no_image_content=true`)**: Enabled anonymously (read-only: `hf_whoami`, `hub_repo_details`, `hf_fs`). Rate limits documented by HF: anonymous `500` API / `3,000` Resolvers / `100` Pages per 5-minute window (subject to change). **Plus** native `hf_space_inspect` & `hf_local_feasibility` tools for Space API/Gradio/MCP/license/auth/VRAM evaluation.
  - **Visual Evaluation (`vision_tools.rs`)**: Honest capability gate reading `NINE-Core` `vision_active`; when VLM is active, sends `image_url` to `/v1/chat/completions`; when VLM is inactive, explicitly reports `vlm_visual_evaluation: unavailable` and runs **separate mechanical image analysis** (silhouette bbox/fill ratio, left-right mirror symmetry IoU, dominant color distribution, edge density via `image` crate).
- **Priority A**
  - **Native Unity & VCC/VRChat Tools (`creative_tools.rs`)**: Zero external unauthenticated listeners or non-commercial dependencies! Auto-detects `2022.3.22f1` / `6000.3.7f1`, lists VCC projects strictly read-only, inspects VPM packages & cached zips, executes **isolated** `-batchmode` Unity scene construction / C# compile verification / asset import / physics simulation, audits Avatar Descriptor / Humanoid Rig / Expression Parameters & Menu / PhysBone / MA / NDMF / Quest compatibility, scaffolds World / UdonSharp scenes, and **hard-guards uploads** (`vrc_upload_guard` blocks external publish/Blueprint/visibility changes without explicit human approval).
  - **Blender ↔ Unity Pipeline (`creative_tools.rs`)**: Validates `.glb`/`.fbx`/`.obj`/`.stl`/`.vrm`/`.png`/`.json` transfer metrics (units, axes, scale, origin, bounds, materials, bones, animations, hierarchy deltas) and mechanical joint/range-of-motion/collision checks.
- **Priority B**
  - **Pure-Rust VRChat OSC (`creative_tools.rs`)**: Zero-dependency UDP OSC 1.0 encoder/decoder compatible with VRChat (`127.0.0.1:9000`/`9001`) and VRCOSC router. Maps agent states (`Idle`/`Listening`/`Thinking`/`Searching`/`Working`/`Waiting`/`Error`/`Completed`), enforces ChatBox limits (144 chars / 9 lines / rate-limit cooldown / kill switch), and restricts avatar parameters to an explicit allowlist.

## 4. Hugging Face MCP Verified Capabilities (Live Unauthenticated Probe)

`POST https://huggingface.co/mcp` (`tools/list`, HTTP 200, `co.huggingface/mcp v0.5.8`):
- **Anonymous (read-only, zero token required)**:
  1. `hf_whoami` — inspect auth context (warns anonymous rate limits apply)
  2. `hub_repo_details` — metadata, license, downloads, files, Space status/hardware, dataset configs/splits
  3. `hf_fs` — unified `hf://` filesystem + semantic search over models, datasets, Spaces, papers, daily papers, collections, and docs
- **Authenticated (`HF_TOKEN`, NOT enabled automatically)**: Repo writes, Sandboxes, Jobs, and user-configured community Gradio MCP Spaces. Use a read-only token if only searching Hub assets.
- **Privacy note**: Calling remote community Spaces sends inputs to third-party hosted apps; never transmit private/workspace files without explicit user approval. Local execution is always preferred when weights and code are open.
