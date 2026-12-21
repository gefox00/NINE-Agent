# Kohaku Challenge Report (Tests 01–09)

All reference assets (`Kohaku_RedFox.blend`, `Kohaku_Motions.blend`, `artifacts/red_fox.glb`) were treated strictly **read-only** (`--factory-startup --disable-autoexec`). Zero geometry, rigs, shaders, or textures were copied into generated prototypes or skill presets.

## 1. Verified Reference Asset Forensics

| Asset | Size (B) | Magic / Format | Key Measured Facts (Blender 5.3.1 / `trimesh 5.2.2`) |
|---|---:|---|---|
| `Kohaku_RedFox.blend` | `935,322` | `28 b5 2f fd` (Zstd), Blender `5.3.1` | `data_objects=27`, `scene_objects=18`, `data_meshes=21`, `data_materials=11`, armature object=`Red Fox \| Rig` / data=`Red Fox \| Skeleton` (**47 bones**, **`Tail.01`..`Tail.08`**, **4 IK constraints**), `actions=2`, `shape_key_blocks=0`, `fps=24` |
| `Kohaku_Motions.blend` | `2,636,219` | `28 b5 2f fd` (Zstd), Blender `5.3.1` | `data_objects=27`, `scene_objects=18`, `data_meshes=21`, `data_materials=11`, **`actions=21`**, **`shape_key_blocks=6`** (`Key` + `Key.001..Key.005`, 17 total key entries), **`fps=30`** |
| `artifacts/red_fox.glb` | `3,020,944` | `glTF` v2 | `10` nodes (`Body`, `Ear_L`, `Ear_R`, `Head`, `Leg_0`..`Leg_3`, `Snout`, `Tail`), `10` meshes, `10` materials, `0` skins, `0` animations, `86,016` verts / `43,008` faces (`watertight=false`) |

## 2. Test Matrix (Tests 01–09)

| Test | Description | Status | Verification Evidence |
|---|---|---|---|
| **Test 01** | Zstd-compressed `.blend` detection & isolated read-only inspection | **PASS** | `test_hr01_compressed_blend_signatures_and_hr03_glb_artifact` + `test_kohaku_real_assets_readonly_bundle_and_fresh_session_recall` |
| **Test 02** | Structural bundle extraction (`scene/geometry/materials/skeleton/animations.json` + `summary.md`) | **PASS** | Exact counts asserted on real `Kohaku_RedFox.blend` & `Kohaku_Motions.blend` |
| **Test 03** | `KnowledgeArtifact` registration for `.blend` & `.glb` (no HTTP 422 empty-text failure) | **PASS** | Rust `enrich_report_with_specialized_analyzer` + Python `file_intel.py` regression tests |
| **Test 04** | Fresh-session recall of 6 Kohaku structural facts purely from SQLite (zero re-parse) | **PASS** | Closed `AgentStore`, reopened handle, all 6 queries (`bone_count`, `Tail.08`, `MCH-Front`, `data_object_count`, `Red Fox \| Skeleton`, `material`) returned hits |
| **Test 05** | Clean-room `procedural-character-modeling` skill creation | **PASS** | `skills/procedural-character-modeling/` (`SKILL.md`, `manifest.json`, `scripts/generate_fox.py`, 5 presets, `references/`, `tests/test_presets.py` OK) |
| **Test 06** | `NINE Fox Prototype 01` generation with IK rig & 8 tail bones | **PASS** | `proto_v3/summer_red.blend`: 16 parts, 4,222 base / 17,500 eval verts, 8 tail bones, 37 bones, 4 IK constraints, `non_manifold=0`, `boundary=0`, `grounding=0.0015 m`, `sym=0.0 m` |
| **Test 07** | ≥3 automated self-verification cycles (render → visual inspect → refine → re-render) | **PASS** | Cycles 1 → 2 → 3 documented below (visually inspected via PNG renders) |
| **Test 08** | Skill reuse in fresh Blender scenes (zero reference to `Kohaku_*.blend`) | **PASS** | `white_fox`, `winter_fox`, `seven_tail`, `nine_tail` all generated in `<1s` each, score `100.0/100.0` |
| **Test 09** | Re-ingest dedup + cascade deletion integrity | **PASS** | Re-ingest returned `status="unchanged"` & same `doc_id`; `knowledge_delete_cascade` removed all hits |

## 3. Prototype 01 Refinement Log (Cycles 1 → 2 → 3)

| Cycle | Key Changes Applied | Base / Eval Verts | Quad Ratio | Grounding Err | Symmetry Err | Quality Score | Visual Critique (Actual PNG Inspection) |
|---|---|---:|---:|---:|---:|---:|---|
| **Cycle 1** (`proto_v1`) | Initial Loft/Sweep builder, `MATERIAL` Workbench shading, 11 torso stations | `1,518` / `1,518` | `0.7087` | `0.0000 m` | `0.00000 m` | `100.0` (metric only) | **Defects caught visually**: angular torso/tail segments, sharp ledge cap at top of thighs/shoulders, jagged orange-white stair-step on chest ruff, tiny dot eyes, clipped `top.png` nose/tail, relative path wrote to wrong root dir |
| **Cycle 2** (`proto_v2`) | Resampled torso (22 stations) + Subsurf L1, tucked tapered shoulder/thigh roots inside ribcage/pelvis, S-curve tail, widened muzzle bridge, pulled camera back (`1.75×`), fixed `Path.resolve()`, removed Blender 5.x `use_nodes` warning | `4,070` / `16,868` | `0.8438` | `0.0015 m` | `0.00031 m` | `100.0` | **Improved**: smooth organic silhouette, full framing in `top.png`, natural leg joins. **Remaining defects**: thin knife-like ears in `front.png`, subtle ring step under jaw, hard polygon step on chest bib |
| **Cycle 3** (`proto_v3`) | Switched Workbench shading to smooth **`VERTEX` (`CoatColor` gradients)**, widened ear base (`0.056 m`) & oriented front face toward `-Y`, enlarged eyes (`1.5×`) with dark eyeliner rims, smooth sock & tail-tip gradients | `4,222` / `17,500` | `0.8442` | `0.0015 m` | `0.00000 m` | `100.0` | **Pass**: smooth fox coat/bib/sock/tail gradients, expressive dark-rimmed amber eyes, crisp triangular ears with pale inner fur & dark tips, balanced S-curve tail |

## 4. Test 08 — Fresh-Scene Skill Reuse Variants

All 4 variants executed via `blender -b --factory-startup --python generate_fox.py` in isolated fresh scenes (zero external `.blend` references, zero copying). Output saved locally under untracked `artifacts/hard_roast/reuse_<variant>/`.

| Variant | Base / Eval Verts | Quad Ratio | Tails | Tail Bones | Total Bones | IK | Dimensions XYZ (m) | Grounding Err | Sym Err | Non-Manifold / Boundary | Score |
|---|---:|---:|---:|---:|---:|---:|---|---:|---:|---:|---:|
| `white_fox` (`白狐`) | `4,222` / `17,500` | `0.8442` | `1` | `8` | `37` | `4` | `[0.2612, 1.6058, 0.7921]` | `0.0015 m` | `0.0 m` | `0 / 0` | **100.0** |
| `winter_fox` (`冬毛の狐`) | `4,222` / `17,500` | `0.8442` | `1` | `8` | `37` | `4` | `[0.2956, 1.6073, 0.7890]` | `0.0015 m` | `0.0 m` | `0 / 0` | **100.0** |
| `seven_tail` (`七尾の狐`) | `7,402` / `30,472` | `0.8732` | `7` | `42` (`7×6`) | `71` | `4` | `[1.0022, 1.6672, 0.8670]` | `0.0015 m` | `0.0 m` | `0 / 0` | **100.0** |
| `nine_tail` (`九尾の狐`) | `8,462` / `34,796` | `0.8781` | `9` | `45` (`9×5`) | `74` | `4` | `[1.1932, 1.7495, 1.0447]` | `0.0015 m` | `0.0 m` | `0 / 0` | **100.0** |

### Honest Visual Critique (Remaining Polish Items)
- On high-fluff presets (`winter_fox`, `seven_tail`, `nine_tail` where `ruff_scale >= 1.24`), the top cap of `Chest_Ruff` creates a visible collar/turtleneck ridge around the neck. Merging `Chest_Ruff` directly into the torso station loft (or tapering the upper edge inward smoothly) is queued as a Cycle 4 improvement.
- Automated `quality_score = 100.0` checks geometry manifoldness, connectivity, grounding, symmetry, and rig counts; it does **not** score artistic aesthetics or fur-card realism. Visual PNG inspection was performed separately.
