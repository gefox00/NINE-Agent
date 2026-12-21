# Blender Intelligence & Procedural Character Modeling

This document describes the verified Blender integration in `NINE-Agent` (tested with **Blender 5.3.1** on Windows 11).

## 1. Format & Header Detection (HR-01)

Both `NINE-Core` (`src/core/file_intel.py`) and `NINE-Agent` (`crates/nine-tools/src/analyzers.rs`) no longer rely solely on `BLENDER` magic bytes:

| Compression | Signature | `NINE-Core` | `NINE-Agent` |
|---|---|---|---|
| Uncompressed | `BLENDER` (`BLENDER-v402`, `BLENDER17-01v0503`) | `compression: "none"`, version parsed | `blend` |
| gzip | `1f 8b` → bounded peek to `BLENDER` | `compression: "gzip"`, version parsed | `blend_gzip` |
| Zstandard | `28 b5 2f fd` (Blender 3.x–5.x default) | `compression: "zstd"`, bounded 256 KiB peek via Python 3.14 `compression.zstd` | `zstd_or_blend_zstd` (routed to Blender CLI when `.blend`) |

- **Verified Real Assets**: `Kohaku_RedFox.blend` (`935,322` B) and `Kohaku_Motions.blend` (`2,636,219` B) are both **Zstandard-compressed Blender 5.3.1 files** (`28 b5 2f fd`).

## 2. Unified Read-Only Isolation & Single-Source Discovery (HR-02)

- `analyzers::discover_blender_exe()` delegates directly to `crate::blender_tools::find_blender_binary()` (single source of truth; no duplicate discovery logic).
- All inspection runs via:
  ```text
  blender -b --factory-startup --disable-autoexec <file.blend> --python-expr <BLENDER_READONLY_INSPECT_PY>
  ```
- Subprocess execution goes through `run_command_with_timeout(..., 90s)` which terminates the entire process tree (`taskkill /F /T /PID` on Windows) on timeout.
- `FileAnalyzer::inspect_and_extract()` allows `BlenderSceneAnalyzer` to extract inspection metrics and searchable `KnowledgeArtifact` chunks in a **single Blender subprocess launch** (eliminating double startup cost).
- `resolve_contained_disk_path()` enforces canonical workspace / `.nine-agent/uploads/` containment before passing paths to CLI analyzers.
- Read-only inspection never writes to the user's `.blend` file and never touches an active interactive Blender scene.

## 3. Structural Extraction (`save_blender_analysis_bundle`)

Writes structured artifacts under `<out_dir>/`:
- `scene.json` — Blender version, scene name, unit system, collections, `data_object_count` vs `scene_object_count`, `mesh_data_block_count`, character bbox excluding large studio backdrops.
- `geometry.json` — per-object base vs evaluated vertex/face counts, triangle/quad/ngon counts, `quad_ratio`, `bmesh` boundary/non-manifold edge counts, surface area, world bbox, UV layers, color attributes, vertex groups, shape keys.
- `materials.json` — node count, image texture node count, Principled BSDF `Roughness` / `Metallic` / `Alpha` defaults.
- `skeleton.json` — armature `object_name` vs `data_name`, bone hierarchy, `use_deform`, tail/ear bones, IK constraints with `subtarget`, `pole_subtarget`, `chain_count`.
- `animations.json` — `fps`, Blender 4.x/5.x safe `actions` (`slots` + `fcurves` compatibility), frame ranges, duration, and `bpy.data.shape_keys` data blocks.
- `summary.md` — concise human-readable digest.

> **Current Limitation**: Automatic multi-angle render export (`renders/`) is implemented in `skills/procedural-character-modeling/scripts/generate_fox.py` for generated assets, but is **not yet integrated** into `save_blender_analysis_bundle()` (`Partially Implemented`). `proportions.json`, `dependencies.json`, and `validation.json` are likewise not yet emitted by `save_blender_analysis_bundle()`.

## 4. KnowledgeArtifact Registration (HR-03)

`LearnFileTool` and `POST /api/files/learn` share `file_intel::enrich_report_with_specialized_analyzer()`:
- Routes `.blend`, `.glb`, `.gltf`, `.stl`, `.obj`, `.ply`, `.3mf` through the specialized analyzer pipeline before checking emptiness.
- Registers rich structured text (`# Structured KnowledgeArtifact: ...`) with `extraction_status = "structural"` instead of rejecting 3D models with HTTP 422.
- Model weights are **never** modified (`operation_kind: "knowledge_registration"`, `model_weights_modified: false`).

## 5. Clean-Room Procedural Character Skill

See `skills/procedural-character-modeling/SKILL.md` for the parametric Loft/Sweep quadruped fox generator (`scripts/generate_fox.py`) with 5 presets (`summer_red`, `white_fox`, `winter_fox`, `seven_tail`, `nine_tail`), multi-material + `CoatColor` vertex attributes, IK paw constraints, configurable tail bone chains, 5-angle Workbench renders, and automated quality evaluation.

## 6. Known Limitations
- Full `.blend` structural parsing requires a locally installed Blender binary (zero GPL-3.0 Blender code is bundled).
- `Kohaku_RedFox.blend` uses non-destructive modifiers and color attributes (`Display`, `Fur`, `Biscuit`); inferring historical sculpting strokes from a finished `.blend` remains a hypothesis unless verified by clean-room regeneration.
- Workbench `color_type = 'VERTEX'` produces smooth coat gradients in headless previews; Principled BSDF EEVEE/Cycles renders are not run by default for speed.
