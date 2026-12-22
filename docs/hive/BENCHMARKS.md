# PROJECT SEPT — HIVE Benchmarks A–F (Live Hardware + Unit Verification)

Measured on **2026-12-22 / 2026-12-23 JST** on local Windows 11 x64 host (RTX 4070 Ti SUPER 16GB + RTX 3060 12GB, 63.7 GiB RAM). No GPU UUIDs, tokens, or LAN IPs are recorded.

## Test Runtime Baseline
- **Inference Engine**: `NINE-Core 1.1.0` (`Muse-Glimmer-1.5-30B-INT4-Q4_K`, profile `BALANCED`, `parallel=1`, `ctx=32768`, `kv_global=q4_1`, `kv_swa=f16`, `use_dflash=true`, `draft_n_max=8`, `split_mode=tensor`, `tensor_split=65,35`, `use_vision=false`).
- **Agent Binary**: `target/release/nine-agent.exe` (`21.38 MB`, branch `feat/hive-v1`, commit `d0b2527`).
- **Search Stack**: 14/14 configured free keyless providers healthy (`nine-searxng` Docker + public APIs).
- **Blender**: `5.3.1` (Steam headless read-only `-b --factory-startup --disable-autoexec`).
- **Unity**: `2022.3.22f1` & `6000.3.7f1` detected; 49 registered VCC user projects strictly untouched.

## Summary Table

| Bench | Mode | Team ID | Outcome | Agents Spawned | Wall (ms) | Summed Inf Wait (ms) | Summed Tool Wait (ms) | Total Tokens | Granted Turns | Peak Queue |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| **A** (Simple `2+2は？`) | `single` | `team_47134fc9` | `completed` | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| **B-pre** (Rust FIFO vs PQ, pre-fix) | `assisted` | `team_90622377` | `failed` (max_steps=6) | 1 | 37,826 | 0 | 0* | 8,995 | 6 | 1 |
| **B-post** (Rust FIFO vs PQ, post-fix) | `assisted` | `team_2f3a1c85` | `completed` (`VERDICT: PASS`) | 2 | 37,714 | 0 | 583 | 9,476 | 6 | 1 |
| **C** (OpenAI SDK vs LangGraph) | `research` | `team_2a08cabb` | `completed` | 3 | 116,572 | 51,891 | 10,367 | 36,426 | 15 | 1 |
| **D-seq** (3× Ez-8 GLB QA, seq) | Blender CPU | n/a | OK | n/a | 2,547 | n/a | n/a | n/a | n/a | n/a |
| **D-par** (3× Ez-8 GLB QA, parallel) | Blender CPU | n/a | OK (**1.52× speedup**) | n/a | 1,673 | n/a | n/a | n/a | n/a | n/a |
| **E** (Ez-8 v4 modular QA plan) | `team` | `team_d652e7bb` | `cancelled` (live cancel test after 2× `REVISE`) | 6 | 302,758 | 116,855 | 9,037 | 90,275 | 59 | 1 |
| **F** (Unity/VRChat safety audit) | `review` | `team_b866e4c7` | `completed` (found real defect!) | 2 | 164,339 | 125,891 | 775 | 72,469 | 27 | 1 |

*\*Pre-fix `AgentResult::failed` zeroed out `tool_wait_ms` (actual per-agent `tool_wait_ms` was `1,813 ms`); fixed in commit `d0b2527`.*

## Key Quantitative Takeaways
1. **Zero overhead in `single` mode (Bench A)**: `0` subagents spawned, `0 ms` runtime overhead (`14–94 ms` local HTTP round-trip).
2. **Real fix validated live (Bench B-pre → B-post)**: Commit `d0b2527` (preserve metrics on failure, log `tools_called`, disable tools + synthesis nudge on final step) turned `failed` into `completed` — `developer_90710e` wrote & compiled `artifacts/fifo_vs_priority_queue.rs` via `rustc --edition 2021`, and `reviewer_c721e9` independently audited it via `analyze_file` and issued `VERDICT: PASS`.
3. **Concurrent tool overlap with single-flight LLM (Bench C)**: Two `Researcher` agents ran concurrently (`researcher_2d6890`: 8 web_search/web_fetch calls, `6,490 ms` tool wait; `researcher_2f4bd0`: 10 calls, `3,877 ms` tool wait; summed `10,367 ms` tool wait) while keeping `peak_queue_depth = 1` on `NINE-Core` (zero GPU thrashing).
4. **Parallel CPU Blender QA speedup (Bench D)**: 3 isolated headless Blender 5.3.1 read-only GLB inspections dropped from `2,547 ms` (sequential) to `1,673 ms` (parallel, **1.52× speedup**). Frozen baseline `blender_ez8_224140.glb` remained bit-identical (SHA-256: `79C8CD19899F0CDF2436932DB60DEC432E4033BE0F26678BF3DDDAE69CE22AAB`).
   - Note: raw glTF import splits UV/normal islands, inflating raw `non_manifold` counts (`14,860` / `36,844` / `36,316`) unless vertex welding is performed prior to edge manifold checks.
5. **High-signal independent security audit (Bench F)**: Both `reviewer_2976b4` and `qa_a417a5` independently inspected `crates/nine-tools/src/creative_tools.rs` read-only and caught a real fail-open condition (`read_vcc_user_projects()` returns `Vec::new()` when `LOCALAPPDATA` or VCC settings are unreadable, bypassing `is_protected_vcc_project`). Zero files modified, zero VCC user projects touched.
6. **Live cancellation & VRAM stability (Bench E)**: `POST /api/hive/teams/team_d652e7bb/cancel` stopped all active agents cleanly (`active_agents=0`, `tasks_cancelled=2`, `NINE-Core inflight_requests=0`). Across the entire session:
   - GPU 0 VRAM: `13,486 MiB` used (`2,576 MiB` free) → `12,791 MiB` used (`3,271 MiB` free)
   - GPU 1 VRAM: `8,571 MiB` used (`3,543 MiB` free) → `8,572 MiB` used (`3,542 MiB` free)
   - Host RAM free: `18.1–19.2 GiB` (zero leaks, zero duplicate model loads, zero OOMs).

## Controlled Unit Verification (Offline)
- `cargo fmt --all -- --check`: PASS
- `cargo clippy --workspace --all-targets -- -D warnings`: 0 warnings
- `cargo test --workspace`: **83 passed, 0 failed, 2 ignored** (incl. 12 HIVE tests: `stage1_tests` 3/3, `stage2_tests` 3/3, `stage3_tests` 6/6)
- `node --check crates/nine-web/assets/app.js` & `mobile.js`: PASS
- Live smoke tests: `/api/hive/status` 200, `/api/integrations/status` 200 (`tools=101`, `skills_active=10/15`, `vcc=49`), `/api/search/status` 200 (`14/14`), `/` 200, `/m` 200.

## Not Measured / Caveats
- Bench E was intentionally cancelled before finishing retry #2 (approaching `96,000` token cap after uncovering the fan-out review barrier race described in `HARD_ROAST_REVIEW.md`).
- `ael` CLI is not installed locally, so `.ael/spec/hive.k` was reviewed manually and not CLI-validated.
- Bench C/E/F `Single`-mode LLM-only baselines were NOT run identically back-to-back because comparing `assisted`/`team` token counts directly against single-turn answers is apples-to-oranges unless paired with equivalent tool loops.
