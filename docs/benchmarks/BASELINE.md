# Performance Benchmark Baseline — Project NINE-Agent (v0.1.0)

- **Captured**: 2026-12-21 (Pre-v0.2.0 refactor, commit `a178ec2`)
- **Hardware**: Intel Core Ultra 9 285K (24T / 8 P-Cores), 63.7 GiB RAM, RTX 4070 Ti SUPER 16GB (`13,157 MiB` used) + RTX 3060 12GB (`9,441 MiB` used)
- **Live Backend**: Project NINE-Core (`127.0.0.1:9191`), `Muse-Glimmer-1.5-30B-Uncensored-Q4_K_M`, Profile `LONG_CONTEXT`, `ctx=131072`, `DFlash-2 CUDA1 n=8`, `NINE_CORE_MIRROR_LM_HEAD=1`

## 1. Live NINE-Core Baseline — Tool Schema Overhead (B01 Reference)

Measured directly against live `http://127.0.0.1:9191/v1/chat/completions` (`temperature=0.0`, `max_tokens=64`, `reasoning_effort="low"`, Japanese greeting `"こんにちは。一言だけ挨拶してください。"`):

| Mode | Tool Count | Schema JSON Size | Real `prompt_n` | Prefill `prompt_ms` | `predicted_n` | Decode TPS | Total Wall Time |
|---|---:|---:|---:|---:|---:|---:|---:|
| **v0.1.0 Default (All Tools)** | 35 | 12,182 chars (~3,481 est tok) | **3,802** | **4,987.8 ms** | 26 | 83.1 tok/s | **6,111 ms** |
| Reduced (4 Core Tools) | 4 | ~1,350 chars | 965 | 1,297.3 ms | 25 | 67.6 tok/s | 1,937 ms |
| Chat-Only (0 Tools) | 0 | 0 chars | 177 | 338.6 ms | 64 | 64.3 tok/s | 1,375 ms |

## 2. Baseline Functional & Reliability Limitations (B06–B10)

| Scenario | v0.1.0 Baseline Behavior |
|---|---|
| **B06 (100-Turn History)** | Mechanical 160-char truncation loses decisions, parameters, and file edits; splits tool call groups; no auto-budget trigger. |
| **B07 (Large Tool Output)** | Full 24KB–60KB outputs kept verbatim in history until manual `/compact`. |
| **B08 (Concurrent Sessions)** | Races on global `active_session_id` via `switch_session` + `run_turn`; messages can cross-contaminate sessions. |
| **B09 (Slow WebSocket Client)** | `broadcast::channel(512)` lag silently kills WS `send_task` (`RecvError::Lagged` exits `while let Ok`). |
| **B10 (Cancellation & Recovery)** | No cancellation token, no stream abort, no persisted interrupted-turn recovery state. |

*Full before/after B01–B10 comparative benchmark results (both isolated Mock Backend and Live NINE-Core) will be recorded in `docs/benchmarks/RESULTS.md` in Phase 9.*
