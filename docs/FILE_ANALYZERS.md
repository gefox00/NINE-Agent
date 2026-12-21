# Specialized File Analyzers

Unified `FileAnalyzer` trait in [analyzers.rs](../crates/nine-tools/src/analyzers.rs) exposing `supports`, `inspect`, `extract`, `summarize`, `generate_preview`, `extract_metadata`, and `validate`.

## Registered Analyzers

| Analyzer | Formats | Measured vs Estimated | Dependencies / Notes |
|---|---|---|---|
| `code_symbol_analyzer` | `.rs`, `.py`, `.c`, `.cpp`, `.cu`, `.cs`, `.js`, `.ts`, `.ps1`, `.scad` | Measured lines/bytes/symbols/tests/entrypoint | Structural line parser + symbol-boundary chunking (`tree-sitter` noted as optional) |
| `blender_readonly_analyzer` | `.blend` (uncompressed `BLENDER`, gzip `blend_gzip`, Zstd `28 b5 2f fd` when `.blend`) | Measured `data_objects` vs `scene_objects`, `mesh_data_blocks`, base vs evaluated verts/edges/faces/tris/quads/ngons, `quad_ratio`, `bmesh` boundary/non-manifold edges, surface area, modifiers, materials (Roughness/Metallic/Alpha/textures), color attrs, UVs, armatures (`object_name`/`data_name`/bones/IK constraints), Blender 4.x/5.x `actions`/`slots`, `fps`, `shape_keys` | Isolated `blender -b --factory-startup --disable-autoexec` via `run_command_with_timeout(90s)` + single-pass `inspect_and_extract` + `save_blender_analysis_bundle` (read-only; delegates discovery to `blender_tools::find_blender_binary()`) |
| `cad_mesh_analyzer` | `.stl`, `.obj`, `.glb`, `.gltf`, `.ply`, `.3mf`, `.step`, `.stp`, `.dxf`, `.svg` | Measured bbox, volume (watertight only), surface area, components, >45° overhang %; Estimated wall thickness & FDM clearance | Uses Python 3.14 `trimesh 5.2.2` with 45s timeout when installed; pure-Rust header fallback otherwise; `.step`/`.dxf` report missing optional libs (`OCCT`/`ezdxf`) |
| `safe_zip_analyzer` | `.zip` | Entry count, compressed/uncompressed bytes, sample file list | Blocks ZIP-Slip (`../`, absolute, drive colon), >200 entries, >16 MiB unpacked, >50x ratio bombs |
| `media_ffprobe_analyzer` | `.wav`, `.mp3`, `.mp4`, `.webm` | Duration, format, stream JSON | Requires `ffprobe` on `PATH` (30s timeout via `run_command_with_timeout`) |
| `image_meta_analyzer` | `.png`, `.jpg`, `.webp`, `.gif`, `.bmp` | Format, dims, mean RGB (PNG), EXIF-present flag | Honest `ocr_available: false` (no local OCR engine installed; never fabricates OCR text) |

Existing pure-Rust OOXML (`.docx`/`.xlsx`/`.pptx`), `FlateDecode` PDF, CSV/JSON/HTML/CP932 parsers remain active in [file_intel.rs](../crates/nine-tools/src/file_intel.rs).
