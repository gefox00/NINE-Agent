# Next Actions (Post Hard Roast)

Prioritized concrete engineering steps remaining after this pass:

1. **Multilingual Neural Embedding Model Evaluation (P1)**
   - Replace English-centric `all-MiniLM-L6-v2` (384-dim) with a true multilingual model (e.g., `intfloat/multilingual-e5-small` or `BAAI/bge-m3` INT8 OpenVINO IR) and re-run `scripts/rag_eval_100.py` plus a 1,000+ document distractor benchmark to push cross-lingual JP→EN Recall@5 above `0.90`.
2. **Automatic `NINE-Agent` → `NINE-Core /nine/embeddings` Live Wiring Verification (P1)**
   - Wire `knowledge.rs` ingest/search callers in `nine-agent-core` / `nine-web` to fetch vectors from `GET/POST /nine/embeddings` automatically (tracking model ID, revision, normalization, and dimension so incompatible vectors never mix).
3. **Complete `save_blender_analysis_bundle` Artifacts (P1)**
   - Add `proportions.json`, `dependencies.json`, `validation.json`, and multi-angle read-only `renders/` (front/back/left/right/top/bottom/perspective/wireframe/bone-overlay) inside `analyzers.rs`.
4. **Fox Skill Cycle 4 Visual Polish (P2)**
   - Eliminate the turtleneck collar ledge on high-`ruff_scale` presets (`winter_fox`, `seven_tail`, `nine_tail`) by merging neck ruff volume into torso cross-section stations.
   - Add animated pose-check script verifying IK paw grounding and tail-chain swing deformation without mesh clipping.
5. **UI Polish & 3D Preview Honesty (P2)**
   - Embed a lightweight local Three.js/glTF viewer or clearly label GLB preview as download/metadata-only in Desktop/Mobile chat cards.
   - Surface per-document `support_level` (`structural` vs `metadata_only` vs `header_only`) badges inside the Knowledge Manager.
6. **Optional External Analyzers (P3)**
   - Optional local OCR (`rapidocr_onnxruntime` / `tesseract`), `tree-sitter` AST bindings, and `ezdxf` / `OCCT` for `.dxf`/`.step` CAD geometry.
7. **Restart Live `NINE-Core` (:9191) When Convenient (Ops)**
   - Once the user's active browser tab finishes with the older `nine_server.py` PID (`:9191`), restart via `NINE-Core/scripts/start_server.ps1` so the live port serves the HR-01/HR-03/HR-06 `file_intel.py` fixes and Sept v1.0 endpoints.
