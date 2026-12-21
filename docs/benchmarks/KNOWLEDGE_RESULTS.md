# Knowledge, RAG, Embedding & Kohaku Challenge Results

Raw data: [knowledge_results_raw.json](knowledge_results_raw.json).
All metrics below were **measured on this host** (Intel Core Ultra 9 285K, RTX 4070 Ti SUPER 16GB, RTX 3060 12GB, Intel AI Boost NPU, Windows 11).

## 1. Local Embedding Backends (`all-MiniLM-L6-v2`, 384-dim)

| Backend | Model IR | Load (ms) | Single P50 (ms) | Single P95 (ms) | Batch 8 P50 (ms) | Batch 8 Throughput | CUDA VRAM Used | Cosine Parity vs NPU |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| `openvino-npu` | `openvino_model.xml` | 2,376.35 | 5.879 | 6.697 | 26.291 | 285.66 texts/s | **0 MiB** | 1.0000 (ref) |
| `openvino-cpu` | `openvino_model_qint8_quantized.xml` | 620.72 | 4.724 | 5.093 | 21.490 | 347.87 texts/s | **0 MiB** | min 0.9964 / mean 0.9974 |
| `onnx-cpu` | `model_qint8_avx512_vnni.onnx` | 147.03 | 4.181 | 4.918 | 29.487 | 276.68 texts/s | **0 MiB** | min 0.9904 / mean 0.9922 |

## 2. 100-Query Bilingual & Synonym RAG Benchmark (`rag_eval_100.py`, HR-05)

Raw data: [rag_eval_100_results.json](rag_eval_100_results.json). Corpus: **28 technical docs** (EN + JP + Blender/CUDA/NINE-Core), **100 queries** (`dev=29`, `eval=71`, `cross_lingual JP→EN=25`, `synonym=25`). OpenVINO NPU `all-MiniLM-L6-v2` IR load: **`975.84 ms`** (**0 MiB CUDA VRAM**).

| Method | All R@5 | All R@10 | All MRR | nDCG@10 | Eval R@5 | Cross-Lingual R@5 | Synonym R@5 | Synonym MRR | P50 (ms) | P95 (ms) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **A.** SQLite FTS5 + LIKE | `0.56` | `0.56` | `0.555` | `0.5563` | `0.5634` | **`0.08`** | `0.80` | `0.80` | `0.061` | `0.102` |
| **B.** Feature-Hash Hybrid (256-dim) | `0.54` | `0.54` | `0.530` | `0.5326` | `0.5775` | **`0.08`** | `0.80` | `0.76` | `0.991` | `1.044` |
| **C.** OpenVINO NPU `all-MiniLM-L6-v2` (384-dim) | **`0.82`** | **`0.88`** | **`0.742`** | **`0.7749`** | **`0.8310`** | **`0.68`** (+60 pts) | **`0.96`** | `0.924` | `3.340` | `3.563` |
| **D.** NPU MiniLM + Adaptive Lexical Reranker | **`0.88`** | **`0.92`** | **`0.8474`** | **`0.8644`** | **`0.8873`** | **`0.80`** (10× vs A/B) | **`1.00`** | **`1.00`** | `3.406` | `3.616` |

> **Hard Roast Finding (HR-05)**: The earlier 10-doc smoke set hid a major weakness: **256-dim feature hashing (`B`) offers ZERO cross-lingual JP→EN improvement over FTS5+LIKE (`0.08` vs `0.08`)** and slightly hurts overall MRR (`0.530` vs `0.555`). Feature hashing is demoted strictly to an offline fallback. Neural embeddings on Intel AI Boost NPU (`C`/`D`) deliver a **10× gain on JP→EN cross-lingual Recall@5** (`0.08 → 0.80`) with **0 MiB CUDA VRAM** at ~3.4 ms P50.

### Prior 10-doc Bilingual Smoke Set (Retained for Historical Comparison)

| Method | Recall@5 | Recall@10 | MRR | nDCG@10 | P50 (ms) | P95 (ms) |
|---|---:|---:|---:|---:|---:|---:|
| SQLite FTS5 `unicode61` only (`knowledge_chunks_fts`) | **0.8000** | — | **0.8000** | — | — | — |
| Hybrid CJK 256-dim + FTS5 (`NINE-Core KnowledgeStore`) | **1.0000** | **1.0000** | **1.0000** | **1.0000** | **1.268** | **2.810** |
| OpenVINO NPU `all-MiniLM-L6-v2` (load 982.44 ms) | **1.0000** | — | **0.9500** | — | **4.948** | **5.911** |

## 3. Real Kohaku Challenge (Read-Only Assets — Verified Forensic Counts)

Full Tests 01–09 matrix and Cycle 1→2→3 refinement log: [KOHAKU_CHALLENGE.md](KOHAKU_CHALLENGE.md).
- `Kohaku_RedFox.blend` (`935,322` B, **Zstandard `28 b5 2f fd`**, Blender 5.3.1 `--factory-startup --disable-autoexec`):
  - **`data_objects=27`**, `scene_objects=18`, **`data_meshes=21`**, `data_materials=11`, `fps=24`, `shape_key_blocks=0`, `actions=2`.
  - Armature object `Red Fox | Rig` / data `Red Fox | Skeleton`: **47 bones**, **8 tail bones** (`Tail.01`..`Tail.08`, `0.663 m`), **4 IK constraints** (`Forearm.L/R -> MCH-Front.L/R`, `Shin.L/R -> MCH-Hind.L/R`).
- `Kohaku_Motions.blend` (`2,636,219` B, **Zstandard `28 b5 2f fd`**, Blender 5.3.1):
  - `data_objects=27`, `scene_objects=18`, `data_meshes=21`, `data_materials=11`, **`actions=21`**, **`shape_key_blocks=6`** (`Key` + `Key.001..Key.005`, 17 total key entries), **`fps=30`**.
- `artifacts/red_fox.glb` (`3,020,944` B, `trimesh 5.2.2`): **10** nodes, **10** meshes, **10** materials, **0** skins, **0** animations, **86,016** verts / **43,008** faces (`watertight=false`).
- Clean-room skill `skills/procedural-character-modeling/` generated `NINE Fox Prototype 01` (Cycles 1→3) and 4 fresh-scene variants (`white_fox`, `winter_fox`, `seven_tail` [42 tail bones / 71 total], `nine_tail` [45 tail bones / 74 total]) with `0` non-manifold/boundary edges and `grounding_error = 0.0015 m`.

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
| K12 | Concurrent main-LLM impact (K22) | **MEASURED (Live `:9193`)** | Main `161.30 tok/s` vs CPU `156.22` (`-3.15%`, CPU `36.0%`, `263.8 t/s`) vs **NPU `158.94` (`-1.46%`, CPU `18.4%`, `282.2 t/s`, `0 MiB` CUDA VRAM)**. Raw: [k22_and_vision_results.json](k22_and_vision_results.json). |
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
