# Test & Benchmark Results (Hard Roast Verification)

All figures distinguish **mock/unit** tests from **real hardware** executions. Zero unmeasured numbers are reported.

## 1. Automated Quality Gates

| Repository | Command | Type | Result |
|---|---|---|---|
| `NINE-Core` | `scripts/run_tests.ps1` | Python unit/HTTP + live OpenVINO NPU test | **45/45 PASS** (`17.54s`) |
| `NINE-Core` | `nine-kernel-bench.exe --verify-only` | Real CUDA **SM89 + SM86** numerical parity | **26/26 PASS** (Q4_K / G256 / SwiGLU / Deq + non-uniform reject) |
| `NINE-Core` | `nine-kernel-bench.exe --test-nan-injection` | Negative safety test | **PASS** (exit code `2` as expected) |
| `NINE-Agent` | `cargo fmt --all -- --check` | Formatting | **PASS** |
| `NINE-Agent` | `cargo check --workspace --all-targets` | Compilation | **PASS** |
| `NINE-Agent` | `cargo clippy --workspace --all-targets -- -D warnings` | Static lint (zero `#[allow]` hacks) | **PASS** (0 warnings) |
| `NINE-Agent` | `cargo test --workspace` | Unit + integration + **real Kohaku `.blend`, HIVE & modeling_router tests** | **86 passed, 0 failed, 2 ignored** (`nine-agent-core` 24 [incl. 12 HIVE], `nine-cli` 2, `nine-context` 5, `nine-core-client` 7, `nine-memory` 6, `nine-protocol` 2, `nine-tools` 30 [incl. 3 `modeling_router`], `nine-tui` 1, `nine-web` 9) |
| `NINE-Agent` | `cargo build --workspace --release` | Production binary build | **PASS** (`39.83s`, `21.41 MB`) |
| `NINE-Agent` | `node --check crates/nine-web/assets/{app,mobile}.js` | JS syntax validation | **PASS** |
| `NINE-Agent` | `python skills/procedural-character-modeling/tests/test_presets.py` | Skill preset contract check | **PASS** (`OK`) |

## 2. Live Hardware K22 — Main LLM + Auxiliary Embedding Interference (§8)

Executed on **ephemeral `nine_server.py` (`127.0.0.1:9193`)** against read-only `Muse-Glimmer-1.5-30B-INT4-Q4_K.gguf` (`BALANCED`, `ctx=8192`, `tensor 65/35`, **DFlash-2 `draft_n_max=8` on `CUDA1`**, `cache_prompt=false`, 795–796 prompt tokens, 160 completion tokens × 2 runs). Raw JSON: [k22_and_vision_results.json](benchmarks/k22_and_vision_results.json).

> **Note**: Pass 1 had `cache_prompt=true` (`prompt_tokens=5` cache hits), `ttft_ms: null`, and `"device": "unknown"`. Those bugs were fixed before collecting Pass 2 below.

| Condition | Reported Aux Device | Fallback | Avg Decode (tok/s) | Decode Δ vs Main | Avg Prefill (tok/s) | Avg TTFT (ms) | Embed Burst (texts/s) | CPU % | RAM (GiB) | GPU0 VRAM (MiB) | GPU1 VRAM (MiB) |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **Main LLM Only** | — | — | **161.30** | ref | `686.85` | `1,271.56` | — | `14.4%` | `37.80` | `12,363` | `8,520` |
| **Main + OpenVINO CPU** | `CPU` | `null` | **156.22** | **`-3.15%`** | `690.27` | `1,294.18` | `263.78` (`1,184` texts, `0` err) | **`36.0%`** | `38.29` | `12,343` | `8,520` |
| **Main + OpenVINO NPU** | `NPU` | `null` | **158.94** | **`-1.46%`** | **`711.68`** | **`1,249.70`** | **`282.21`** (`1,232` texts, `0` err) | `18.4%` | `38.59` | `12,353` | `8,520` |

**Engineering Conclusion**: On this PC (Core Ultra 9 285K + RTX 4070 Ti SUPER + RTX 3060), **OpenVINO NPU (`Intel(R) AI Boost`)** beats OpenVINO CPU on all axes during concurrent LLM inference: less than half the decode interference (`-1.46%` vs `-3.15%`), much lower CPU load (`18.4%` vs `36.0%`), higher embedding throughput (`282.2` vs `263.8 texts/s`), and **zero CUDA VRAM contention**.

## 3. Live Hardware Multimodal Vision Probe (§9)

Randomized `SystemRandom` probe PNG (`640×400`, zero filename hints) sent as `data:image/png;base64,...` to `VISION` profile (`mmproj-Muse-Glimmer-1.5-30B-INT4.gguf`, load `11.91 s`, `prompt_tokens=534`).

| Pass | `max_tokens` | Ground Truth (left / center / right) | Model Response | Strict JSON Match | Verdict |
|---|---:|---|---|---:|---|
| **Pass 1** | `256` | yellow triangle / blue circle / red square | Truncated mid-JSON (`{"items":[{"zone":"left","color":"`) after exhausting reasoning tokens | `0/3` (`0.00`) | **FAIL (budget exhaustion)** |
| **Pass 2** | `1536` | blue circle / yellow square / green square | Exact valid JSON matching all 3 `(zone, color, shape)` tuples (`13.29 s`, `372` completion tok) | **`3/3` (`1.00`)** | **PASS (`passed_strict: true`)** |

- `GET /nine/capabilities` honesty verified: `supported_active=false, mmproj_loaded=false` before `VISION` load; `supported_active=true, mmproj_loaded=true` after `VISION` load.
- **VRAM warning**: GPU0 held `15,551 / 16,376 MiB` (`511 MiB` free) during `VISION` (`8192` ctx); GPU1 held `4,220 MiB`.

## 4. 100-Query Bilingual & Synonym RAG Benchmark (HR-05)

See [KNOWLEDGE_RESULTS.md](benchmarks/KNOWLEDGE_RESULTS.md) & [rag_eval_100_results.json](benchmarks/rag_eval_100_results.json).
- **A (FTS5+LIKE)**: All R@5 `0.56`, JP→EN R@5 `0.08`, P50 `0.061 ms`.
- **B (256-dim Feature Hash)**: All R@5 `0.54`, JP→EN R@5 `0.08`, P50 `0.991 ms`.
- **C (OpenVINO NPU `all-MiniLM-L6-v2`)**: All R@5 **`0.82`**, JP→EN R@5 **`0.68`**, Synonym R@5 **`0.96`**, P50 `3.340 ms`.
- **D (NPU MiniLM + Adaptive Lexical Reranker)**: All R@5 **`0.88`**, JP→EN R@5 **`0.80`**, Synonym R@5 **`1.00`** (MRR **`1.00`**), P50 `3.406 ms`.

## 5. Kohaku Challenge (Tests 01–09)

See full forensic table, Cycle 1→2→3 refinement metrics, and 4 fresh-scene variant outputs in [KOHAKU_CHALLENGE.md](benchmarks/KOHAKU_CHALLENGE.md).

## 6. HIVE v1 Live Hardware Benchmarks (A–F)

Measured against live `NINE-Core 1.1.0` (`Muse-Glimmer-1.5-30B-INT4-Q4_K`, `BALANCED`, `parallel=1`), `nine-searxng`, and headless Blender `5.3.1`. See full metrics and traces in [docs/hive/BENCHMARKS.md](hive/BENCHMARKS.md) and [docs/hive/HARD_ROAST_REVIEW.md](hive/HARD_ROAST_REVIEW.md).
- **A (`single`)**: `0` agents, `0 ms`, `0` tokens.
- **B (`assisted`, post-fix `d0b2527`)**: `completed`, `37,714 ms`, `9,476` tokens, `VERDICT: PASS`.
- **C (`research`, 2 parallel Researchers → Analyst)**: `completed`, `116,572 ms`, `36,426` tokens, `10,367 ms` summed tool wait overlapped (`peak_queue_depth=1`).
- **D (3× Ez-8 GLB QA, seq → parallel Blender)**: `2,547 ms → 1,673 ms` (**1.52× speedup**).
- **E (`team` + live cancel)**: `cancelled` cleanly (`inflight=0`, `active_agents=0`) after 2× `REVISE` uncovered `HR-HIVE-01`.
- **F (`review`, Unity/VRChat audit)**: `completed`, `164,339 ms`, `72,469` tokens; independently caught fail-open VCC guard (`HR-HIVE-03`).

## 7. Organic Modeling Backends (`SEPT-B005`)

See full comparison tables and Hard Roast review in [docs/modeling/BENCHMARK_REPORT.md](modeling/BENCHMARK_REPORT.md).
- **BAB `0.5.6` minimal suite**: `11/11 PASS` (`nm=0, bd=0`); **`sand3d 1.8.0` minimal suite**: `8/8 PASS` (`nm=0, bd=0`).
- **B005-A (5 organic basics)**: `sand3d` uses **2.1×–3.9× fewer est. tokens**; Native `animal_tail`/`limb` left `40`/`32` open edges while BAB & `sand3d` achieved **`0 / 0`** on all 10 runs.
- **B005-B (Clean Room fox base mesh, no fur)**: Mode B BAB `uniform res=56` (`5.91s`, `10,504` tris, `0/0`), Mode C `sand3d` (`45.58s`, `629` est. tok, `371,202` tris, `0/0`), Mode D Hybrid (`10.72s`, `25,772` tris, `0/0`).
