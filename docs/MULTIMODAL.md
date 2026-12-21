# Multimodal & Auxiliary Inference (NINE-Core + NINE-Agent)

## Capabilities Discovery

`NINE-Core` exposes `GET /nine/capabilities` and `NINE-Agent` queries it via `LlmClient::fetch_core_capabilities` (`GET /api/capabilities`).

| Capability | Endpoint (`NINE-Core`) | Implementation Status | Notes |
|---|---|---|---|
| **Vision (`mmproj`)** | `/v1/chat/completions` (`image_url`) | **Live Verified** (`VISION` profile, load `11.91s`) | Randomized `eval_probe.png`: Pass 1 (`max_tokens=256`) truncated after reasoning (`0/3`); Pass 2 (`max_tokens=1536`, `13.29s`) scored **`3/3` strict JSON match**. GPU0 tight (`15,551 / 16,376 MiB`, `511 MiB` free at `ctx=8192`). |
| **Embeddings (384-dim)** | `POST /nine/embeddings` & `/v1/embeddings` fallback | **Live** via `py -3.11` persistent worker (`src/backends/openvino/embed_service.py`) | Cached `sentence-transformers/all-MiniLM-L6-v2` on **Intel AI Boost NPU** (fallback OpenVINO CPU -> ONNX Runtime CPU). **Zero CUDA GPU0/GPU1 VRAM.** |
| **Rerank** | `POST /nine/rerank` | **Live** hybrid dense+lexical adaptive fusion (`lexical_only` fallback) | Honestly reports `cross_encoder_loaded: false` |
| **Tokenize** | `POST /nine/tokenize` | Proxies `llama-server /tokenize` when ready; conservative CJK estimate otherwise | Reports `is_estimated: true/false` explicitly |

## Measured Local Embedding Benchmarks (Intel Core Ultra 9 285K)

| Backend | Model File | Load (ms) | Single P50 (ms) | Single P95 (ms) | Batch 8 (texts/s) | Cosine Parity vs NPU |
|---|---|---:|---:|---:|---:|---:|
| `openvino-npu` | `openvino_model.xml` | 2,376.35 | 5.879 | 6.697 | 285.66 | 1.0000 (ref) |
| `openvino-cpu` | `openvino_model_qint8_quantized.xml` | 620.72 | 4.724 | 5.093 | 347.87 | min 0.9964 / mean 0.9974 |
| `onnx-cpu` | `model_qint8_avx512_vnni.onnx` | 147.03 | 4.181 | 4.918 | 276.68 | min 0.9904 / mean 0.9922 |

Priority policy: **LLM-first** — the auxiliary embedding worker allocates zero CUDA VRAM on GPU 0 (RTX 4070 Ti SUPER) or GPU 1 (RTX 3060).
Note: `all-MiniLM-L6-v2` is English/code-optimized (`multilingual: false`). Japanese queries rely on hybrid CJK bigram/trigram + SQLite FTS5 RRF fusion. Also present read-only on disk: `D:\AI\LLM\nomic-ai\nomic-embed-text-v1.5-GGUF\nomic-embed-text-v1.5.f32.gguf`.
