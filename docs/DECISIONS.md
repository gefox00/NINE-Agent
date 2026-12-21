# Architectural Decision Records (Hard Roast Mission)

## ADR-001: Bounded Zstandard & gzip Header Peeking (HR-01)
- **Context**: `Kohaku_RedFox.blend` and `Kohaku_Motions.blend` are Zstandard-compressed (`28 b5 2f fd`, Blender 5.3.1), causing `data[:7] == b"BLENDER"` checks to misclassify them as generic binaries.
- **Decision**: Add bounded decompression peeking (`256 KiB` cap against bombs) using stdlib `gzip` + Python 3.14 `compression.zstd` in `NINE-Core/src/core/file_intel.py`, and detect `blend` / `blend_gzip` / `zstd_or_blend_zstd` in `NINE-Agent/crates/nine-tools/src/analyzers.rs`, routing `.blend` files to isolated Blender CLI for real structural extraction.
- **Trade-off**: Generic `.zst` archives share `28 b5 2f fd`; Rust only dispatches Zstd bytes to Blender when extension is `.blend` so non-Blender archives are unaffected.

## ADR-002: Single-Source Blender Discovery & Single-Pass `inspect_and_extract` (HR-02)
- **Context**: `analyzers.rs` duplicated Blender binary discovery separately from `blender_tools.rs`, and `LearnFileTool` / `api_file_learn` called `inspect()` followed by `extract()` (launching Blender twice).
- **Decision**: Delegate `discover_blender_exe()` to `crate::blender_tools::find_blender_binary()`, add default trait method `FileAnalyzer::inspect_and_extract()` overridden by `BlenderSceneAnalyzer`, enforce `taskkill /F /T /PID` on Windows timeouts inside `run_command_with_timeout()`, and extract shared `file_intel::enrich_report_with_specialized_analyzer()` + `resolve_contained_disk_path()`.

## ADR-003: Structured `KnowledgeArtifact` Instead of Empty-Text HTTP 422 (HR-03)
- **Context**: 3D models (`.blend`, `.glb`) had rich metadata/structures (`nodes`, `materials`, `bones`, `IK`, `actions`) but `text_extracted == ""`, causing knowledge registration to fail with 422.
- **Decision**: Introduce `KnowledgeArtifact` (metadata, support level, measured vs estimated metrics, searchable semantic text, provenance, `model_weights_modified: false`) across both `NINE-Core` and `NINE-Agent`.

## ADR-004: Authority Separation Between NINE-Core and NINE-Agent (HR-04)
- **Context**: Both repos shipped overlapping file-analysis and SQLite knowledge endpoints.
- **Decision**: `NINE-Core` is authoritative for LLM inference, Vision (`mmproj`), neural Embeddings (`OpenVINO NPU/CPU` / `ONNX Runtime CPU`), Reranking, Tokenization, and GPU/NPU resource telemetry. `NINE-Agent` is authoritative for file attachments, specialized analyzers, workspace-isolated Knowledge Base, Cognitive Memory, Experience Learning, Dynamic Skills, Approvals, and UI. Core standalone knowledge endpoints remain intact for standalone Core users and are tagged `authority: "standalone_core"`.

## ADR-005: Feature-Hash Hybrid RAG Demoted to Lightweight Fallback (HR-05)
- **Context**: 100-query bilingual evaluation (`rag_eval_100.py`, 28 docs, 25 cross-lingual JP→EN queries) proved 256-dim feature hashing scored **0.08 Recall@5** on cross-lingual JP→EN queries (identical to FTS5+LIKE `0.08`!), whereas OpenVINO NPU `all-MiniLM-L6-v2` scored **0.68 Recall@5**, rising to **0.80 Recall@5** with adaptive lexical reranking (`0.88` overall R@5, `1.00` synonym MRR).
- **Decision**: Treat feature hashing strictly as an offline fallback when `NINE-Core` neural embeddings are unavailable; do not claim semantic cross-lingual equivalence.

## ADR-006: Honest Terminology — Knowledge Registration vs Model Weight Training (HR-06)
- **Context**: UI/API labels like `"ファイル学習"` / `"学習完了"` blurred RAG indexing with neural weight fine-tuning.
- **Decision**: Rename Desktop & Mobile UI buttons, tooltips, error messages, and toasts to `"知識登録"` / `"登録済"` / `"知識登録完了 (重み未変更)"` / `"学習用JSONL"`, and tag API responses with `operation_kind: "knowledge_registration"` and `model_weights_modified: false`.

## ADR-007: No Intel iGPU Claimed on Desktop Core Ultra 9 285K SKU
- **Context**: Live `ov.Core().get_property(d, 'FULL_DEVICE_NAME')` enumerated `CPU` (`Ultra 9 285K`), `GPU.0` (`RTX 4070 Ti SUPER dGPU`), `GPU.1` (`RTX 3060 dGPU`), and `NPU` (`Intel(R) AI Boost`). No Intel iGPU device is exposed to OpenVINO on this host.
- **Decision**: Report Intel iGPU as `unsupported` on this machine rather than falling back or mislabeling dGPU as iGPU.

## ADR-008: Clean-Room Procedural Loft/Sweep Skill Over External Asset Copying
- **Context**: Copying `Kohaku_RedFox.blend` would violate original-synthesis integrity and prevent true multi-tail generalization.
- **Decision**: Implement `skills/procedural-character-modeling/scripts/generate_fox.py` purely from math Loft/Sweep curves, cubic Bezier plumes, automated grounding/connectivity/symmetry checks, and JSON presets.
