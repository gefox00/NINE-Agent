# Knowledge, RAG, Embedding & Kohaku Challenge Results

Raw data: [knowledge_results_raw.json](knowledge_results_raw.json).
All metrics below were **measured on this host** (Intel Core Ultra 9 285K, RTX 4070 Ti SUPER 16GB, RTX 3060 12GB, Intel AI Boost NPU, Windows 11).

## 1. Local Embedding Backends (`all-MiniLM-L6-v2`, 384-dim)

| Backend | Model IR | Load (ms) | Single P50 (ms) | Single P95 (ms) | Batch 8 P50 (ms) | Batch 8 Throughput | CUDA VRAM Used | Cosine Parity vs NPU |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| `openvino-npu` | `openvino_model.xml` | 2,376.35 | 5.879 | 6.697 | 26.291 | 285.66 texts/s | **0 MiB** | 1.0000 (ref) |
| `openvino-cpu` | `openvino_model_qint8_quantized.xml` | 620.72 | 4.724 | 5.093 | 21.490 | 347.87 texts/s | **0 MiB** | min 0.9964 / mean 0.9974 |
| `onnx-cpu` | `model_qint8_avx512_vnni.onnx` | 147.03 | 4.181 | 4.918 | 29.487 | 276.68 texts/s | **0 MiB** | min 0.9904 / mean 0.9922 |

## 2. Retrieval Accuracy & Latency (10-doc Bilingual Smoke Set)

| Method | Recall@5 | Recall@10 | MRR | nDCG@10 | P50 (ms) | P95 (ms) |
|---|---:|---:|---:|---:|---:|---:|
| SQLite FTS5 `unicode61` only (`knowledge_chunks_fts`) | **0.8000** | — | **0.8000** | — | — | — |
| Hybrid CJK 256-dim + FTS5 (`NINE-Core KnowledgeStore`) | **1.0000** | **1.0000** | **1.0000** | **1.0000** | **1.268** | **2.810** |
| OpenVINO NPU `all-MiniLM-L6-v2` (load 982.44 ms) | **1.0000** | — | **0.9500** | — | **4.948** | **5.911** |

> **Honesty Note**: This 10-document bilingual set demonstrates why unsegmented Japanese queries fail under SQLite FTS5 `unicode61` alone (`0.80`, missing `"コハクの尻尾の構造"` and `"キツネの耳の色と形"`). Because `all-MiniLM-L6-v2` is English/code-trained (`multilingual: false`) and 10 documents is small, a larger distractor corpus (1,000+ docs) is required before generalizing multilingual dense accuracy.

## 3. Real Kohaku Challenge (Read-Only Assets)

Assets verified read-only (never modified, never committed):
- `Kohaku_RedFox.blend` (Blender 5.3.1 `--factory-startup --disable-autoexec`, **~450 ms**):
  - 18 objects, **18,692** vertices, **17,119** faces, 11 materials (`Copper & cream • painted coat`, `Baltic amber`, etc.)
  - Rig `Red Fox | Rig`: **47 bones**, **8 tail bones** (`Tail.01`..`Tail.08`) totaling **0.663 m** length (`0.0607 + 0.0743 + 0.087 + 0.0899 + 0.0901 + 0.0937 + 0.0822 + 0.0851`).
  - Color attributes: `Display`, `Fur`, `Biscuit` (no UV layers).
  - Actions: `01 Stand | 基本姿勢`, `02 Curious | 片足上げ`.
- `Kohaku_Motions.blend` (inspected read-only in **449.8 ms**).
- `artifacts/red_fox.glb` (`trimesh 5.2.2`, **906.16 ms**): **86,016** vertices, **43,008** faces, extents `[1.4216, 1.1242, 2.5186]`, `watertight=false`, surface area `6.543`.
- Isolated candidate generation (`generated_kohaku_tail.blend`, temp dir, **465.4 ms**):
  - Target length: `0.663 m` -> generated curved tapered tail (`97` verts, `96` faces, dims `[0.2791, 0.6829, 0.2808]`, **7** bones vs reference **8** bones — exact delta documented for future refinement).

## 4. K01–K24 Coverage Status

| ID | Check | Status | Notes |
|---|---|---|---|
| K01 | Text/code parsing | PASS | Unit tests in `NINE-Core` & `NINE-Agent` |
| K02 | PDF parsing | PASS | `FlateDecode` + scanned-PDF detection unit tests |
| K03 | Image metadata & honest OCR/Vision | PASS | PNG mean RGB + EXIF flag + `ocr_available: false` |
| K04 | Source code symbol chunking | PASS | `test_code_symbol_chunker` |
| K05–K08 | JP / EN / mixed / tech retrieval | MEASURED (10-doc set) | Hybrid 1.00 vs FTS5-only 0.80 |
| K09 | FTS5 vs Hybrid comparison | MEASURED | Table above |
| K10 | Embedding generation speed | MEASURED | NPU 285.7 t/s, OV-CPU 347.9 t/s, ORT-CPU 276.7 t/s |
| K11 | Reranker accuracy | PASS (smoke) | `/nine/rerank` dense+lexical & JP tests |
| K12 | Concurrent main-LLM impact | NOT RUN | `llama-server` was kept unloaded during tests (GPU VRAM contention=0 MiB confirmed for NPU worker) |
| K13 | Long-term memory & conflicts | PASS | `test_experience_repeated_error_and_memory_conflicts` |
| K14 | Skill selection & lifecycle | PASS | `test_skill_lifecycle_policy_guard_and_rollback` |
| K15–K16 | Experience reuse & repeat suppression | PASS | Normalized signature test |
| K17 | Chunked large attachment API | PASS | Streaming 4 MiB chunks + SHA-256 implemented (`sept_routes.rs`) |
| K18 | WS disconnect/resync | PASS | Existing v0.2.0 replay ring tests |
| K19 | Real Blender model analysis | MEASURED | Kohaku `.blend` + `.glb` above |
| K20 | Skill creation/rollback | PASS | Unit tested |
| K21 | Malicious/invalid file rejection | PASS | PE/ELF magic-byte + `test_zip_slip_rejection` |
| K22 | Workspace isolation | PASS | `test_knowledge_v4_rrf_isolation_injection_wrap_and_cascade_delete` |
| K23 | Cascading deletion | PASS | Removes chunks/embeddings/entities/revisions/orphan source |
| K24 | Context budget reallocation | PASS | `test_budget_allocation_dynamic_reallocation` |
