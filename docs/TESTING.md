# Testing, Fault Injection & Verification Guide (v0.2.0)

## 1. Quick Verification Commands (Windows PowerShell)

```powershell
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

All tests run exclusively inside isolated `std::env::temp_dir()` directories and NEVER touch real user data, real SQLite stores, or external services.

## 2. Test Coverage Matrix Across All 9 Crates

| Crate | Test Suite Focus |
|---|---|
| `nine-protocol` | `EventEnvelope` seq/critical serialization round-trip, `ExecutionMode` & `ToolCategory` parsing, critical-event classification. |
| `nine-memory` | SQLite WAL + FTS5 + Japanese LIKE search, exact dedup & automatic superseding, scope isolation, `v1 -> v2` migration with pre-migration `.bak_v0_*` backup preserving existing data, corrupted JSON detection (`CorruptedData`), exclusive-lock `SQLITE_BUSY` retry, `PRAGMA query_only` read-only fault injection, interrupted turn recovery & archived message round-trip. |
| `nine-context` | 100+ turn Japanese specification change (`8080 -> 9195`, `幅=48mm -> 52mm`), rejected alternative retention across multiple re-compressions, atomic `assistant(tool_calls)` / `tool` integrity verification, non-recursive LLM summarizer failure fallback (never loses history), 60%/75%/90% budget triggers & large tool output archiving + verbatim retrieval. |
| `nine-core-client` | `InferencePolicy` hysteresis & cooldown anti-flapping, XML fallback tool-call parsing, `MockInferenceBackend` mid-stream `CancellationToken` abort. |
| `nine-tools` | Dynamic `ExecutionMode` tool selection & `Arc` schema cache hit verification, filesystem/patch/undo/workspace-boundary enforcement, shell denylist & subprocess cancellation (`.kill_on_drop(true)`), memory tools round-trip, Win32 `pc_list_windows` & `pc_screenshot` safety, pure-Rust CDP browser lifecycle. |
| `nine-agent-core` | Concurrent PC + Mobile session isolation (0 cross-contamination), session switch & delete during in-flight inference (deleted session never resurrected), session-bound single-use approval across UI switch, mid-stream cancellation + `EventHub` replay, dynamic tool mode & mid-turn `tool_enable_category` unlock, concurrent compaction vs active turn serialization, deterministic `PRAGMA query_only` persistence-failure fault injection verifying `AgentEvent::PersistenceFailed` + `unsaved == true` + recovery, crash recovery verifying `Interrupted` transition with 0 auto-replayed side effects. |
| `nine-web` | Desktop & Mobile static assets & REST APIs, constant-time Bearer/Cookie/Magic-link auth + QR SVG/Terminal generation, slow WebSocket client surviving `> 1,350`-event `RecvError::Lagged` burst + `?last_seq=` reconnect replay, dual Desktop + Mobile WS clients running concurrent sessions with zero cross-contamination. |
| `nine-tui` | Event sequence deduplication (`last_seq`), `TurnCancelled` and `PersistenceFailed` UI state updates. |
| `nine-cli` | Log redaction verifying Bearer tokens, `token=` query params, `api_key`, and `Cookie` headers are masked before disk write. |

## 3. Reproducible Benchmark Harness (B01–B10)

```powershell
# Isolated deterministic Mock Backend suite (CI-safe, no GPU required)
cargo run --release -p nine-web --example bench_suite -- --mode mock

# Live Project NINE-Core suite (requires NINE-Core running on 127.0.0.1:9191)
cargo run --release -p nine-web --example bench_suite -- --mode live

# Both Mock + Live suites via helper script
.\scripts\run_benchmarks.ps1 -Mode both
```

## 4. Windows-Specific Manual Verification Steps

Because headless CI runners and locked/disconnected Windows sessions (`WinDisc`) cannot exercise interactive Win32 desktop input or physical smartphone Wi-Fi browsers, verify the following on a live unlocked Windows 11 desktop:

1. **Unlocked Desktop PC-Use**: Run `nine-agent web`, trigger `pc_screenshot` and `pc_list_windows` from the UI, verify PNG renders cleanly and `pc_clipboard` read/write round-trips Japanese text.
2. **Real Smartphone PWA over LAN**: Start `nine-agent web --mobile-port 9196`, scan the printed QR code from a smartphone on the same Wi-Fi, verify magic-link cookie login, toggle Wi-Fi off/on mid-stream to confirm automatic WS reconnect + `?last_seq=` resync, and send prompts simultaneously from PC and smartphone on two different sessions.
3. **Interactive TUI**: Launch `nine-agent tui`, verify `Shift+Enter` / `Ctrl+J` multiline input, start a long reply and press `Ctrl+X` to cancel mid-stream, and verify clean terminal restoration on `Ctrl+C` / quit.
4. **Live Doctor Check**: Run `.\target\release\nine-agent.exe doctor` and confirm all checks report OK.
