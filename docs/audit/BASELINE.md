# Phase 0 Baseline Report — Project NINE-Agent (v0.1.0 -> v0.2.0)

- **Audit Date**: 2026-12-21
- **Baseline Git Commit**: `a178ec2` (`Initial public release: Project NINE-Agent (MIT License)`)
- **Workspace Crates (8)**: `nine-protocol`, `nine-memory`, `nine-core-client`, `nine-tools`, `nine-agent-core`, `nine-tui`, `nine-web`, `nine-cli`
- **Target Hardware Verified**: Windows 11 x64, Intel Core Ultra 9 285K (24T / 8 P-Cores), 63.7 GiB RAM, RTX 4070 Ti SUPER 16GB (`sm_89`) + RTX 3060 12GB (`sm_86`), Intel AI Boost NPU, Project NINE-Core (`127.0.0.1:9191`).

## 1. Cargo Baseline Checks

| Command | Result | Duration | Notes |
|---|---|---|---|
| `cargo fmt --all -- --check` | **PASS** (exit 0) | <1s | Clean formatting baseline |
| `cargo check --workspace --all-targets` | **PASS** (exit 0) | 3.39s | Zero compiler warnings |
| `cargo clippy --workspace --all-targets` | **PASS** (exit 0) | 3.74s | Zero clippy warnings (note: 2 `#[allow(...)]` exist: `nine-agent-core/src/lib.rs:81`, `nine-memory/src/lib.rs:88`) |
| `cargo test --workspace` | **PASS** (exit 0) | ~2.0s | **10 tests total** (see breakdown below) |

### Test Coverage Breakdown (Baseline v0.1.0)

| Crate | Unit/Integration Tests | Coverage Gaps |
|---|---|---|
| `nine-protocol` | 0 | No serialization/event round-trip tests |
| `nine-core-client` | 1 | XML fallback parser only; no SSE stream/cancel/retry tests |
| `nine-memory` | 2 | Basic memory CRUD/Japanese search + session round-trip; no DB lock/readonly/corruption/migration tests |
| `nine-tools` | 5 | FS/patch/undo, shell denylist, memory tools, Win32 PC-Use, pure-Rust CDP |
| `nine-agent-core` | **0** | Zero concurrency, session isolation, context compaction, cancellation, or approval tests |
| `nine-tui` | **0** | Zero event handling or lag recovery tests |
| `nine-web` | 2 | Static assets/API + Bearer/Cookie/magic-link auth; zero WebSocket lag/resync/concurrency tests |
| `nine-cli` | 0 | No CLI smoke tests |

## 2. Error-Swallowing & Panic Pattern Inventory (Baseline)

Scanned across `crates/*/src/*.rs` (including test modules):

| Pattern | Total Matches | High-Risk Production Locations |
|---|---|---|
| `let _ =` | 45 | `nine-agent-core`: `persist_session` (`:116`, silently drops SQLite save errors!), `events_tx.send` (all broadcasts); `nine-web`: `handle_ws` (`:577,579`), `api_clear` (`:705`), `api_session_get` (`:920`); `nine-tui`: `run_turn` (`:441`); `browser_tools`: child kill / profile cleanup (`:140,169-171`) |
| `.ok()` | 6 | `nine-tools/src/lib.rs:41` (`CheckpointStack::record_before_edit` silently drops unreadable file content, causing false-positive undo) |
| `.unwrap()` | 90 | `nine-memory`: 11x `self.conn.lock().unwrap()`; `nine-tools`: 3x `self.items.lock().unwrap()`, `browser_tools.rs:260` (concurrent panic!), `mcp_client.rs:153,165` (TOCTOU panic!); `nine-agent-core:376` (`registry.get("git_diff").unwrap()`); `nine-core-client:410` (`Regex::new().unwrap()`) |
| `.expect(` | 2 | Test code only (`nine-tools/src/lib.rs`) |
| `.unwrap_or_default(` | 17 | `nine-memory:290,314` (silently wipes corrupted session JSON to `vec![]`), `nine-agent-core:296` (drops pinned memories on DB error), `nine-web:831,903` (returns HTTP 200 empty arrays on DB errors) |
| `TODO`/`FIXME`/`todo!`/`unimplemented!` | 0 | None |

## 3. Baseline Tool Schema & Live NINE-Core Performance

Measured live on local Project NINE-Core (`Muse-Glimmer-1.5-30B-Uncensored-Q4_K_M`, profile `LONG_CONTEXT`, `ctx=131072`, `DFlash-2 CUDA1 n=8`, `temperature=0.0`, `max_tokens=64`, Japanese prompt `"こんにちは。一言だけ挨拶してください。"`):

- **Registered Tools**: 35 tools (`12,182` JSON bytes, ~`3,481` estimated tokens sent unconditionally on every turn).

| Configuration | Tool Count | `prompt_n` (real tokens) | Prefill `prompt_ms` | `predicted_n` | Decode TPS | Wall Time |
|---|---:|---:|---:|---:|---:|---:|
| **Baseline (All 35 tools)** | 35 | **3,802** | **4,987.8 ms** | 26 | 83.1 tok/s | **6,111 ms** |
| Reduced (4 core tools) | 4 | 965 (-74.6%) | 1,297.3 ms (-74.0%) | 25 | 67.6 tok/s | 1,937 ms (-68.3%) |
| Chat-only (0 tools) | 0 | 177 (-95.3%) | 338.6 ms (-93.2%) | 64 | 64.3 tok/s | 1,375 ms (-77.5%) |

**Key Finding**: Unconditional injection of all 35 tool schemas accounts for **3,625 prompt tokens** and **4.65 seconds** of Prefill/TTFT overhead on a trivial greeting. Dynamic tool selection (`Phase 6`) is therefore one of the highest-impact performance improvements possible on local dual-GPU inference.
