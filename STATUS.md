# Project Status — `NINE-Agent` (Sept)

**Updated**: 2026-12-23 (Post Organic Modeling Backend Integration)
**Branch**: `feat/organic-modeling-backends` (branched from `main` @ `0a17f6a`)

Classification key:
- **Implemented and Verified**: code complete and verified by automated tests and/or live hardware run.
- **Implemented but Unverified**: code present, end-to-end live verification pending.
- **Partially Implemented**: core path works; documented sub-features remain pending.
- **Experimental**: functional but opt-in / tuning ongoing.
- **Unsupported**: unavailable on this hardware/runtime environment.
- **Blocked**: blocked by external constraint or missing dependency.

| Area | Status | Evidence / Notes |
|---|---|---|
| Session isolation, ContextManager, SQLite v4 reliability, WebSocket replay, cancellation/recovery | **Implemented and Verified** | **86 passed, 0 failed, 2 ignored**, strict clippy 0 warnings |
| Free Keyless Web Search Infrastructure (Option C) | **Implemented and Verified** | `14/16` free keyless providers healthy (`nine-searxng` Docker + `docker exec` WSL2 mirrored fallback + 13 public APIs); `brave`/`tavily` optional unconfigured |
| Creative Engineering Toolchain Expansion (`creative_tools.rs`, upgraded `mcp_client.rs`) | **Implemented and Verified** | **`104` native tools** (incl. 3 `modeling_*` tools), **`19` skills (`14` active / `4` validated / `1` draft)**, Streamable HTTP/SSE + HF/BAB/`sand3d` MCP, Unity `2022.3.22f1` & `6000.3.7f1` detected, Blender `5.3.1`; live VCC compile/OSC client untested |
| Organic Modeling Backends (`BAB 0.5.6` out-of-tree + `sand3d 1.8.0` venv + `modeling_router.rs`) | **Implemented and Verified** (open P1/P2s tracked) | BAB **11/11 PASS**, `sand3d` **8/8 PASS**, B005-A/B completed (Mode B uniform `5.91s` / `10.5k` tris, Mode D hybrid `10.72s`, Mode C `629` est. tok / `371k` tris), RAG `modeling_docs` (9 docs / 42 chunks). Live `Muse-Glimmer-1.5` routing test pending (`HR-MODEL-01`) |
| Inline Chat Image Rendering (`markdown.js`, `/api/workspace-media`) | **Implemented and Verified** | Desktop + Mobile inline image display with traversal guard unit test PASS |
| **PROJECT SEPT — HIVE v1** (`crates/nine-agent-core/src/hive/`, `hive_routes.rs`, `.ael/spec/hive.k`) | **Implemented and Verified** (open P1s tracked) | 12/12 HIVE tests + live Benchmarks A–F (`single` 0ms, `assisted` PASS, `research` overlapped, Blender 1.52×, `review` caught fail-open VCC bug, live cancel verified). See `docs/hive/HARD_ROAST_REVIEW.md` (`HR-HIVE-01..06`) |
| VCC user project protection (`creative_tools.rs`) | **Partially Implemented** (P1 defect found) | Bench F caught fail-open when `LOCALAPPDATA`/VCC settings are unreadable (`HR-HIVE-03`); fix pending |
| Sept profile & immutable approval precedence (`sept.rs`) | **Implemented and Verified** | `test_sept_profile_init_and_no_overwrite` |
| HR-01 Compressed `.blend` detection (`none` / `gzip` / `zstd`) | **Implemented and Verified** | `NINE-Core` 45/45 + `NINE-Agent` real `Kohaku_RedFox.blend` & `Kohaku_Motions.blend` |
| HR-02 Single-source Blender discovery, timeout tree-kill, single-pass `inspect_and_extract` | **Implemented and Verified** | `analyzers.rs` delegates to `blender_tools::find_blender_binary()` |
| HR-03 Structured `KnowledgeArtifact` registration for 3D models | **Implemented and Verified** | GLB + Zstd `.blend` register cleanly (no HTTP 422); fresh-session recall 6/6 |
| HR-04 Core vs Agent authority separation | **Implemented and Verified** | Core standalone KB tagged `authority: "standalone_core"`; Agent owns workspace KB |
| HR-05 100-query RAG benchmark & hash demotion | **Implemented and Verified** | NPU MiniLM + rerank: **0.88** R@5, **0.80** JP→EN (vs **0.08** hash/FTS5) |
| HR-06 Honest UI/API terminology (`知識登録`, `model_weights_modified: false`) | **Implemented and Verified** | Desktop/Mobile HTML + JS + Core API updated |
| `save_blender_analysis_bundle` (`scene/geometry/materials/skeleton/animations.json`, `summary.md`) | **Partially Implemented** | Core 6 files verified on real assets; `proportions/dependencies/validation.json` and auto `renders/` pending |
| Clean-room skill `skills/procedural-character-modeling/` + Prototype 01 (Cycles 1–3) + Test 08 (4 variants) | **Implemented and Verified** | All 5 variants score `100.0`, `0` non-manifold/boundary; high-fluff neck collar polish queued for Cycle 4 |
| OpenVINO NPU (`Intel(R) AI Boost`) concurrent embedding (K22) | **Implemented and Verified** | Live Pass 2: `-1.46%` decode impact (`282.2 txt/s`, `0` err, `0 MiB` CUDA VRAM) vs CPU `-3.15%` |
| Multimodal Vision (`mmproj-Muse-Glimmer-1.5-30B-INT4.gguf`) | **Implemented and Verified** | Live Pass 2: **3/3 strict JSON match** (`max_tokens=1536`, `13.29 s`); GPU0 tight (`511 MiB` free) |
| Auto `NINE-Agent` → `NINE-Core /nine/embeddings` ingest/query wiring | **Partially Implemented** | Endpoints & DB storage verified separately; automatic caller fetch pending live restart of `:9191` |
| Dynamic `InferencePolicy` auto profile switching | **Experimental** | Disabled by default (`auto_switch_enabled: false`) |
| Multilingual embedding model (`multilingual-e5` / `bge-m3`) | **Implemented but Unverified** / Pending | Currently uses English/code-trained `all-MiniLM-L6-v2` |
| **Intel iGPU** OpenVINO backend | **Unsupported** | Desktop Ultra 9 285K SKU exposes only `CPU`, `GPU.0` (4070 Ti S), `GPU.1` (3060), `NPU` |
| Local OCR (`rapidocr`/`tesseract`), `tree-sitter`, `OCCT`/`ezdxf` CAD parsing | **Unsupported** (optional deps absent) | Honestly reported as `ocr_available: false` / fallback mode |
| Embedded interactive GLB 3D viewport in Web/Mobile UI | **Partially Implemented** | Download + metadata/structure extraction work; interactive WebGL viewer not bundled |
| Live `:9191` `NINE-Core` server (`Muse-Glimmer-1.5-30B-INT4-Q4_K`, `BALANCED`, `parallel=1`) | **Implemented and Verified** | Live `NINE-Core 1.1.0` confirmed running and tested via HIVE Benchmarks A–F |
