# Project NINE-Core Native Integration (v0.2.0)

## 1. Backend Abstraction (`crates/nine-core-client`)

NINE-Agent communicates with inference servers through the `InferenceBackend` async trait:

- **`NineCoreBackend`**: Native integration with Project NINE-Core (`http://127.0.0.1:9191`), probing verified endpoints and degrading cleanly if NINE-Core is offline.
- **`OpenAICompatibleBackend`**: Pure OpenAI Chat Completions fallback for LM Studio, llama.cpp `llama-server`, vLLM, SGLang, or hosted endpoints.
- **`MockInferenceBackend`**: Deterministic scripted / echo backend used by concurrency, cancellation, compaction, WebSocket, and benchmark suites without GPU/network dependencies.

## 2. Verified Project NINE-Core Endpoints Used

All endpoints below were verified directly against `NINE-Core/src/server/nine_server.py`:

| Endpoint | Method | Usage in NINE-Agent |
|---|---|---|
| `/v1/chat/completions` | `POST` | Streaming SSE chat & tool calls (`stream: true`, cancellation via `CancellationToken`) |
| `/nine/status` | `GET` | Active model name, `model_path`, profile, `ctx`, split mode, DFlash-2 status, rolling decode TPS, draft acceptance rate |
| `/nine/telemetry` | `GET` | Live per-GPU VRAM used/total, GPU utilization %, GPU temperature (°C) for RTX 4070 Ti SUPER (GPU0) and RTX 3060 (GPU1) |
| `/nine/profiles` | `GET` | Dynamically fetches all supported NINE-Core execution profiles (`BALANCED`, `FAST_DECODE`, `FAST_PREFILL`, `CODING`, `AGENTIC`, `LONG_CONTEXT`, `LOW_POWER`, `LOW_VRAM`, `VISION`) |
| `/nine/load` | `POST` | Profile switching; **v0.2.0 bugfix** reads active `model_path` from `/nine/status` before calling `POST /nine/load` so switching profile preserves the currently loaded model instead of reverting to `DEFAULT_MODEL`, with a 260s HTTP timeout covering NINE-Core's 240s reload window |
| `/nine/capabilities` | `GET` | **Sept v1.0**: reports live `vision` (`mmproj_loaded`, `mmproj_available_on_disk`), `embeddings` (OpenVINO NPU/CPU worker state, 0 MiB CUDA VRAM), `rerank` mode, and `tokenize` exactness |
| `/nine/embeddings` & `/v1/embeddings` | `POST` | **Sept v1.0**: 384-dim `all-MiniLM-L6-v2` embeddings via persistent `py -3.11` OpenVINO NPU/CPU or ONNX Runtime CPU worker (max batch 64, LRU cache, backpressure) |
| `/nine/rerank` | `POST` | **Sept v1.0**: hybrid dense + lexical reranking (`cross_encoder_loaded: false`) |
| `/nine/tokenize` | `POST` | **Sept v1.0**: exact backend tokenization when `llama-server` is `ready`, explicit `estimated` fallback when unloaded |

### Dynamic Context Limit Discovery

`NineCoreBackend::capabilities()` reads the active `ctx` reported by `/nine/status` (e.g., `131072` under `LONG_CONTEXT`) and feeds it into `ContextBudgetConfig.model_context_limit`, eliminating hardcoded 32K assumptions while falling back to `--context-limit` on generic OpenAI servers.

## 3. Opt-In `InferencePolicy` (Cooldown & Hysteresis)

`InferencePolicy` evaluates telemetry and prompt token pressure to recommend NINE-Core profile transitions (`BALANCED`, `FAST_DECODE`, `LONG_CONTEXT`) while guarding against oscillation:

- **Minimum Cooldown (`cooldown_secs`, default `300s`)**: Prevents frequent model reloads (each reload on 30B GGUF takes tens of seconds).
- **Hysteresis**: Requires context usage to cross an upper watermark before upshifting to `LONG_CONTEXT` and drop substantially below a lower watermark before downshifting back.
- **Disabled by Default (`auto_switch_enabled: false`)**: Profile auto-switching is strictly opt-in so background inference is never disrupted unexpectedly during active multi-step sessions; manual switching via Web UI, Mobile UI, or `nine_core_switch_profile` tool remains available at any time.

## 4. Fallback Behavior

If Project NINE-Core is unreachable or the user points `--api-base` at LM Studio / vLLM / OpenAI:

- `fetch_telemetry()` returns `connected: false` without failing turns.
- `capabilities()` reports conservative OpenAI-compatible defaults (`supports_profile_switch = false`, `supports_gpu_telemetry = false`).
- All core coding, file, git, shell, PC-use, browser, memory, context compaction, and Web/Mobile UI features continue working seamlessly.
