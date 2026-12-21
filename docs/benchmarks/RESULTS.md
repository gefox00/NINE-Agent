# Performance & Reliability Benchmark Results — Project NINE-Agent v0.2.0

- **Date**: 2026-12-21
- **Reproducible Runner**: `cargo run --release -p nine-web --example bench_suite -- --mode both` (or `.\scripts\run_benchmarks.ps1`)
- **Host Environment**: Windows 11 x64, Intel Core Ultra 9 285K (24T / 8 P-Cores), 63.7 GiB RAM, NVIDIA RTX 4070 Ti SUPER 16GB + NVIDIA RTX 3060 12GB
- **Live NINE-Core Configuration**: `127.0.0.1:9191`, `Muse-Glimmer-1.5-30B-Uncensored-Q4_K_M`, Profile `LONG_CONTEXT`, `ctx=131072`, `DFlash-2 CUDA1 n=8`, `GPU0 = 13,156 / 16,376 MiB (30°C)`, `GPU1 = 9,441 / 12,288 MiB (35°C)`
- **Benchmark Harness Process Overhead** (Full B01–B10 Mock + Live run): `0.219 s` total host CPU time (Rust release binary).

> **Transparency Note**: Mock Backend results and Live NINE-Core results are strictly separated below. All measurements were executed directly on this machine with zero fabricated figures. On multi-step Live scenarios (`B02`, `B03`, `B04`), `Prompt Tok` reflects the final step's incremental prompt tokens reported by llama.cpp (after KV prefix caching reused step 1's schema prefix); end-to-end tool-schema savings appear directly in `Wall (ms)`.

---

## 1. Live Project NINE-Core Benchmark Results (Real GPU Inference)

Measured end-to-end through `AgentRuntime` → `NineCoreBackend` → live `NINE-Core` (`temperature=0.0`, `reasoning_effort="low"`):

| ID | Scenario | Variant | Tools Sent | Est. Schema Tok | Reported Prompt Tok (Final Step) | Completion Tok | TTFT (ms) | Total Wall (ms) | Decode TPS | Result | Notes |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---|---|
| **B01** | Simple Japanese chat | `v0.1_all_tools` (baseline) | 38 | 4,294 | **4,424** | 33 | **6,154.8** | **6,391.8** | 49.1 | PASS | Full 38-tool schema prefill penalty |
| **B01** | Simple Japanese chat | **`v0.2_auto`** | **0** | **1** | **400** (**-91.0%**) | 21 | **986.2** (**-84.0% / 6.24x**) | **988.7** (**-84.5% / 6.46x**) | 67.0 | **PASS** | Zero-LLM-cost classifier omits tools for chat |
| **B01** | Simple Japanese chat | **`v0.2_chat`** | **0** | **1** | **394** (**-91.1%**) | 21 | **897.7** (**-85.4% / 6.86x**) | **900.1** (**-85.9% / 7.10x**) | 67.5 | **PASS** | Explicit Chat mode |
| **B02** | Single file read (2 steps) | `v0.1_all_tools` (baseline) | 38 | 4,294 | 213 *(step 2 cached)* | 40 | 813.1 *(step 2)* | **7,112.3** | 80.2 | PASS | `accurate=true`, full schema prefill on step 1 |
| **B02** | Single file read (2 steps) | **`v0.2_auto`** | **10** | **1,341** (**-68.8%**) | 214 *(step 2 cached)* | 40 | 740.2 *(step 2)* | **4,293.4** (**-39.6% / 1.66x**) | 92.4 | **PASS** | `accurate=true`, 100% tool selection accuracy |
| **B03** | Multi-file search (2 steps) | `v0.2_auto` | 11 | 1,496 (-65.2%) | 131 *(step 2 cached)* | 133 | 615.1 | **6,436.3** | 62.6 | **PASS** | `found_beta=true` (`grep_search` located marker) |
| **B04** | Small code edit (3 steps) | `v0.2_coding` | 18 | 2,278 (-47.0%) | 154 *(step 3 cached)* | 31 | 612.5 | **6,272.9** | 122.2 | **PASS** | `read_file` + `edit_file` (`8080 -> 9090`), `checkpoints=1` |
| **B10** | Live mid-stream cancel | `v0.2_cancel` | 0 | 0 | — | — | **0.3** *(cancel)* | **0.3** *(cancel)* | — | **PASS** | Cooperative stream abort in `< 1 ms`, `state=Cancelled` |

### Key Live Takeaways

- **Simple Japanese chat (B01)** improved by **6.46× total latency** (`6,391.8 ms → 988.7 ms`) and **-91.0% prompt tokens** (`4,424 → 400`) under default `ExecutionMode::Auto` without sacrificing answer quality.
- **Single file read coding turn (B02)** improved by **1.66× total latency** (`7,112.3 ms → 4,293.4 ms`, **-39.6%**) with **-68.8% tool schema tokens** (`4,294 → 1,341`) and 100% accurate tool selection.
- **Live cancellation (B10)** aborts streaming and transitions turn state to `Cancelled` in **0.3 ms** client-side.

---

## 2. Isolated Mock Backend Benchmark Results (B01–B10 Full Matrix)

Measured deterministically against `MockInferenceBackend` in isolated temporary workspaces (verifying runtime, context compression, concurrency isolation, WebSocket lag recovery, and lifecycle overhead independent of GPU jitter):

| ID | Scenario | Variant | Tools | Est. Schema Tok | Before / Prompt Tok | After / Comp Tok | Wall (ms) | Compression Ratio | Result | Verification Details |
|---|---|---|---:|---:|---:|---:|---:|---:|---|---|
| **B01** | Simple Japanese chat | `v0.1_all_tools` | 38 | 4,294 | 4,933 | 6 | 0.8 | — | PASS | `sent_tools=38` |
| **B01** | Simple Japanese chat | `v0.2_auto` | 0 | 1 | 640 (-87.0%) | 6 | 0.3 | — | PASS | `sent_tools=0` |
| **B01** | Simple Japanese chat | `v0.2_chat` | 0 | 1 | 640 (-87.0%) | 6 | 0.4 | — | PASS | `sent_tools=0` |
| **B02** | Single file read | `v0.1_all_tools` | 38 | 4,294 | 5,076 | 18 | 0.7 | — | PASS | `steps=2, read_verified=true` |
| **B02** | Single file read | `v0.2_auto` | 10 | 1,341 | 2,123 (-58.2%) | 18 | 0.9 | — | PASS | `steps=2, read_verified=true` |
| **B03** | Multi-file search | `v0.2_auto` | 20 | 2,339 | 3,120 | 19 | 0.8 | — | PASS | `steps=3, glob+grep_found=true` |
| **B04** | Small code edit + checkpoint | `v0.2_coding` | 18 | 2,278 | 3,155 | 13 | 1.2 | — | PASS | `file_updated=true, checkpoints=1` |
| **B05** | Multi-tool + dynamic unlock | `v0.2_auto` | 14 | 1,903 | 2,826 | 21 | 1.8 | — | PASS | `steps=4, unlocked_nine_core=true, memories=1` |
| **B06** | 100-turn Japanese history | `v0.2_structured_summary` | 0 | 0 | **8,661** | **2,127** | **1.9** | **4.07×** *(24.6%)* | PASS | Archived 194 msgs verbatim; retained revised spec `9195` & `52mm` & rejected `8080` |
| **B07** | Large tool output (35 KB) | `v0.2_archive_tidy` | 1 | 0 | **10,908** | **1,023** | **0.2** | **10.66×** *(9.4%)* | PASS | `exact_restore=true` via SQLite `archived_messages` |
| **B08** | 4 concurrent sessions × 5 turns | `v0.2_isolated` | 0 | 0 | — | 20 turns | **5.6** | — | PASS | `cross_contamination=0, isolated=true` |
| **B09** | Slow WS client (1,400-event burst) | `v0.2_ws_resync` | 0 | 0 | — | 1,401 evts | **11.6** | — | PASS | `lag_survived=true, reconnect_replay=true` |
| **B10** | Cancel mid-stream + crash recovery | `v0.2_lifecycle` | 0 | 0 | — | — | **0.2** | — | PASS | `cancel_latency=0.2ms, recovered_interrupted=1, replayed_side_effects=0` |

---

## 3. Before (v0.1.0) vs After (v0.2.0) Summary

| Dimension | v0.1.0 Baseline | v0.2.0 Reliability Release | Delta |
|---|---|---|---|
| **Live B01 Prompt Tokens** | 3,802 *(35 tools)* / 4,424 *(38 tools)* | **400** *(Auto)* / **394** *(Chat)* | **-91.0%** |
| **Live B01 TTFT** | 4,987.8 ms *(35 tools)* / 6,154.8 ms *(38 tools)* | **986.2 ms** *(Auto)* / **897.7 ms** *(Chat)* | **6.24× – 6.86× faster** |
| **Live B02 Total Turn Latency** | 7,112.3 ms *(38 tools)* | **4,293.4 ms** *(Auto, 10 tools)* | **-39.6% (1.66× faster)** |
| **B06 100-Turn Compaction** | Destructive 160-char truncation; drops spec changes & splits tool calls | **4.07× compression** (`8,661 → 2,127 tok`), 194 verbatim archives, spec revisions & rejected alternatives preserved | Qualitative + 75.4% token cut |
| **B07 35 KB Tool Output** | Kept verbatim in history (~10,908 tok) | **10.66× compression** (`10,908 → 1,023 tok`), lossless SQLite archive retrieval | **-90.6%** |
| **B08 Concurrent PC + Mobile** | Global `active_session_id` race; cross-session leakage possible | Explicit `TurnRequest` + per-session locks; **0/20** cross-contaminations | P0 resolved |
| **B09 Slow WS Client (1,400 events)** | `RecvError::Lagged` silently killed WS sender task (0% recovery) | **100% survival** via `EventHub` replay / `ResyncRequired` + `?last_seq=` reconnect | P0 resolved |
| **B10 Cancellation & Crash Recovery** | No cancel token; no interrupted-turn recovery | **0.2–0.3 ms** cancel abort + `Interrupted` recovery with **0** side-effect replays | P1 resolved |
| **Task Success / Error Rate (B01–B10)** | N/A (B06–B10 unsupported) | **21/21 PASS (100% success, 0% error rate)** | Verified |
