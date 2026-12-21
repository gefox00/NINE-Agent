# Project NINE-Core Enhancement Requirements

This document records backend capabilities that do **not** yet exist in `NINE-Core/src/server/nine_server.py` (audited 2026-12-21) and would further improve NINE-Agent reliability, latency, and observability once implemented in Project NINE-Core. NINE-Agent v0.2.0 does **not** assume or call any of these non-existent endpoints.

---

## R1. Model-Preserving Profile Switch Endpoint (`POST /nine/profile` or Optional `keep_model`)

- **Current Gap**: `POST /nine/load` reverts to `DEFAULT_MODEL` whenever the `model` field is omitted. NINE-Agent v0.2.0 works around this by querying `GET /nine/status` for `model_path` first and forwarding it explicitly.
- **Requested Enhancement**: Allow `POST /nine/load` with `{ "profile": "CODING" }` (or a dedicated `POST /nine/profile`) to preserve the currently loaded model path atomically on the server side, and return an async job ID / progress SSE stream so clients do not wait synchronously up to 240s.

## R2. Server-Side In-Flight Generation Cancellation (`POST /nine/cancel` or Slot Abort)

- **Current Gap**: Cancelling a turn in NINE-Agent drops the HTTP SSE connection cleanly (`< 1 ms` client-side), relying on llama.cpp's client-disconnect detection to free the single inference slot. Under heavy prompt prefill, llama.cpp may continue prefilling until the next checkpoint before releasing the slot.
- **Requested Enhancement**: Expose `POST /nine/cancel` (optionally scoped by `request_id` or `slot_id`) that signals the underlying llama.cpp slot to abort prompt evaluation and decode immediately.

## R3. Accurate Tokenizer Proxy (`POST /tokenize` or `POST /nine/tokenize`)

- **Current Gap**: NINE-Core does not proxy llama.cpp's `/tokenize` endpoint. NINE-Agent v0.2.0 uses a conservative CJK-aware heuristic (`TokenBudgetReport.is_estimated = true`).
- **Requested Enhancement**: Proxy `POST /tokenize` (and batch token counting) from the active llama.cpp server so `nine-context` can compute exact prompt/tool-schema/history budgets for any loaded GGUF vocabulary.

## R4. Live KV Cache & Slot Utilization Telemetry (`GET /nine/slots` / KV Fields in `/nine/telemetry`)

- **Current Gap**: `GET /nine/telemetry` reports GPU VRAM/utilization/temperature, and `GET /nine/status` reports static `ctx` and rolling TPS, but neither exposes live KV cache occupancy, active prefix-cache hit ratio, or queue depth (`--parallel 1`).
- **Requested Enhancement**: Proxy llama.cpp `/slots` metrics into `/nine/telemetry` (active slot state, `n_past` / KV fill %, prefix cache reused tokens, active queue length).

## R5. Push Telemetry Stream (`GET /nine/telemetry/stream` SSE or WebSocket)

- **Current Gap**: NINE-Agent polls `GET /nine/status` + `GET /nine/telemetry` periodically (every 4–5 seconds).
- **Requested Enhancement**: Provide an SSE/WebSocket telemetry stream (e.g., 1 Hz when active, 0.2 Hz idle) to reduce polling overhead and deliver immediate profile-reload / thermal-throttle notifications.

## R6. Dynamic DFlash-2 Runtime Control

- **Current Gap**: NINE-Core currently reports DFlash-2 configuration and advisory acceptance recommendations, without applying dynamic `draft_n_max` changes live.
- **Requested Enhancement**: Expose live DFlash-2 draft-length tuning or automatic disable/enable when acceptance falls below break-even on code-heavy or creative prompts.

## R7. Multi-Slot Concurrency (`--parallel >= 2`) for Concurrent Desktop + Mobile Sessions

- **Current Gap**: NINE-Core launches llama.cpp with `--parallel 1`. NINE-Agent v0.2.0 isolates concurrent sessions cleanly at the runtime/lock layer, but simultaneous LLM requests from Desktop and Smartphone serialize inside llama.cpp's single slot.
- **Requested Enhancement**: Offer an opt-in multi-slot profile (e.g., `AGENTIC_MULTI` with `--parallel 2`) when VRAM headroom permits, and advertise `max_concurrent_requests` in `GET /nine/status`.
