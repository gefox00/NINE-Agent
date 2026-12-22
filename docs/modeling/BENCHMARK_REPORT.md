# SEPT Organic Modeling Benchmark & Hard Roast Report (`SEPT-B005`)

Measured on **2026-12-23 JST** on local Windows 11 host (`Blender 5.3.1` + out-of-tree `blender-agent-bridge 0.5.6`, isolated `sand3d 1.8.0` / `bpy 5.2.6 LTS` venv). All triangle and manifold counts come from `scripts/render_glb_workbench.py` after welding split glTF seams (`dist=1e-5`). Token counts are **estimated** (`chars / 3.5` heuristic, explicitly marked `est_tok`).

## 1. B005-A — Five Organic Shape Basics (3 Backends)

| Shape | Backend | OK | Wall (ms) | Est. Tokens | Tris (welded) | Raw NM | Welded NM / BD | World Size (m) |
|---|---|---|---:|---:|---:|---:|---:|---|
| `smooth_blend` | `native` | Yes | 3,213 | 216 | 12,024 | 0 | 0 / 0 | 0.697×0.437×0.448 |
| `smooth_blend` | `agent_bridge` | Yes | 1,251 | 179 | 9,060 | 0 | 0 / 0 | 0.699×0.439×0.449 |
| `smooth_blend` | `sand3d` | Yes | 2,224 | **69** | 21,912 | 0 | 0 / 0 | 0.698×0.438×0.438 |
| `animal_tail` | `native` | Yes | 756 | 199 | 1,400 | 110 | **40 / 40 (open)** | 0.121×0.522×0.153 |
| `animal_tail` | `agent_bridge` | Yes | 1,139 | 198 | 2,284 | 0 | **0 / 0** | 0.146×0.533×0.183 |
| `animal_tail` | `sand3d` | Yes | 1,069 | **88** | 3,644 | 324 | **0 / 0** | 0.152×0.194×0.500 |
| `skull_muzzle` | `native` | Yes | 897 | 338 | 7,262 | 0 | 0 / 0 | 0.191×0.228×0.132 |
| `skull_muzzle` | `agent_bridge` | Yes | 1,697 | 518 | 2,808 | 0 | 0 / 0 | 0.191×0.241×0.140 |
| `skull_muzzle` | `sand3d` | Yes | 1,186 | **133** | 21,780 | 0 | 0 / 0 | 0.191×0.248×0.155 |
| `limb` | `native` | Yes | 815 | 182 | 96 | 38 | **32 / 32 (open)** | 0.090×0.115×0.360 |
| `limb` | `agent_bridge` | Yes | 1,239 | 286 | 1,576 | 0 | **0 / 0** | 0.093×0.116×0.406 |
| `limb` | `sand3d` | Yes | 1,038 | **87** | 3,644 | 384 | **0 / 0** | 0.088×0.110×0.360 |
| `torso_neck` | `native` | Yes | 917 | 287 | 10,766 | 0 | 0 / 0 | 0.192×0.623×0.316 |
| `torso_neck` | `agent_bridge` | Yes | 1,353 | 353 | 4,044 | 0 | 0 / 0 | 0.193×0.624×0.321 |
| `torso_neck` | `sand3d` | Yes | 1,284 | **140** | 24,128 | 0 | 0 / 0 | 0.193×0.523×0.399 |

- **`sand3d` token savings (measured heuristic)**: **2.1×–3.9× fewer tokens** than BAB JSON / raw `bpy` across all 5 basics.
- **Native curve defects**: `animal_tail` (`40` open/NM edges) and `limb` (`32` open/NM edges) produced uncapped non-manifold meshes; both `agent_bridge` and `sand3d` achieved **`0 / 0` welded NM/BD** on **10/10** shapes.

## 2. B005-B — Clean Room Winter Red Fox Base Mesh (No Fur Hiding Base Defects)

| Mode | Wall (ms) | Est. Tokens | Tris (welded) | Welded NM / BD | World Size (m) | Direct Visual Inspection (5-angle Workbench PNG) |
|---|---:|---:|---:|---:|---|---|
| **A: Native (`bpy`)** | 1,689 | 591 | 15,700 | 0 / 0 | 0.194×1.305×0.603 | **Fail visually**: floating beaded tail spheres, stovepipe cylinder neck, cone snout, pipe legs. |
| **B: BAB `uniform` (`res=56`)** | **5,910** | 2,158 | **10,504** | **0 / 0** | 0.243×1.335×0.601 | **Best single-mesh organic fox**: continuous cranium/cheeks/muzzle/ears/neck/torso/4 articulated bent legs/paws/tail; slight polygonal facet along tail. |
| **B: BAB `adaptive_dual` (`4..6`)** | 36,037 | 2,158 | **7,266** | **0 / 0** | 0.249×1.355×0.602 | Lowest tris (`-31%` vs uniform), but **6.1× slower** and visible octree stair-stepping on thin legs at depth 4–6. |
| **C: `sand3d 1.8.0` (2-tier `blend`)** | 45,577 | **629** | 371,202 | **0 / 0** | 0.239×1.335×0.614 | **Smoothest tail curve & 3.4× fewer tokens**, but waist/hip creases remain sharp at `r=12/24` and voxel blend inflates tris (`371k`). |
| **D: Hybrid (`BAB uniform core + sand3d tail + Native`)** | 10,717 | 2,416 | 25,772 | **0 / 0** | 0.246×1.351×0.614 | **Best visual silhouette**: seamless BAB anatomy + buttery-smooth `sand3d` curved tail attached flush. *(Workbench material polish bug: tail rendered solid white — see HR-MODEL-03.)* |

*Note: Raw `NINE-Agent/benchmarks/SEPT-B005/renders/*` images were inspected directly via image reader; `NINE-Core` VLM (`mmproj`) remains disabled on `BALANCED`.*

## 3. Verification Matrix
- **BAB minimal suite**: `11/11 PASS` (7 shapes + `inspect` + `sample_sdf` + `update` + `adaptive_dual`, all `nm=0, bd=0`).
- **sand3d minimal suite**: `8/8 PASS` (blend, vase, tail, branches, limb, skull_muzzle, param regen `0.11→0.15`, spline sweep; all `nm=0, bd=0`).
- **stdio MCP handshakes**: `bab` (`6` tools) and `sand3d` (`4` tools) verified.
- **Rust workspace gates**: `cargo fmt --all -- --check` PASS, `cargo clippy --workspace --all-targets -- -D warnings` 0 warnings, `cargo test --workspace` **86 passed, 0 failed, 2 ignored** (incl. 3 `modeling_router` tests).
- **Release build**: `target/release/nine-agent.exe` (`21.41 MB`), `modeling_backend_status` / `modeling_route_task` / `modeling_compile_semantic` confirmed registered (`104` total tools).
- **RAG technical docs**: `collection='modeling_docs'` indexed **9 docs / 42 chunks** (`fts_sanity_hits=13`), tagged `asset_kind:technical_doc` & `clean_room:allowed`.

## 4. Hard Roast Review

### Caught & Fixed During Execution
1. **`sand3d` API mismatches in initial adapter**: `transform()` uses `rx=-90` (not `rotate=`), and `branches()` yields `_Axis` objects (not a 2-tuple). Fixed in `scripts/sand3d_mcp.py` and re-verified.
2. **Right-hand rule `sand3d` rotation bug in B005-B**: Initial `FOX_SAND3D_CODE` used `rx=90` (mapping `+Z` to `-Y`), floating the tail in front of the fox. Replaced with world-space `s3d.spline` + `s3d.sweep` and tiered `blend(r=24)` / `blend(r=12)` honoring `sand3d`'s thickness check.
3. **`sand3d` on Steam Blender `5.3.1`**: Direct import emitted `bpy.rna ERROR incorrect subclassing of SRNA 'Object'`. Resolved by strict isolation inside `.nine-agent/venvs/sand3d/` (`bpy 5.2.6 LTS`).
4. **Hardcoded user path in `modeling_router.rs`**: Replaced with `LOCALAPPDATA` lookup before commit.
5. **Hardcoded tool-count tests (`101 → 104`)**: Updated both unit assertions in `crates/nine-tools/src/lib.rs`.

### Open Issues & Residual Risks
- **HR-MODEL-01 (P1 — Live LLM run pending)**: `NINE-Core` (`:9191`) was stopped during this run, so live `Muse-Glimmer-1.5` end-to-end tool selection + retry rate with the 3 new tools was **NOT measured**. Re-run live once `NINE-Core` is started.
- **HR-MODEL-02 (P2 — `sand3d` voxel blend triangle explosion)**: `r=12` voxelizes at `2.4 mm` globally, producing **`371,202` tris** on a fox base mesh. Add optional decimation/remesh step or expose explicit `step=` before game/VRChat export.
- **HR-MODEL-03 (P2 — Mode D tail material polish bug)**: In `b005b_modeD_hybrid/side.png`, the tail rendered entirely white because GLB material re-assignment / `poly.center.y > 0.72` threshold applied `TailTipWhite` to the whole tail in Workbench. Fix threshold using `matrix_world @ poly.center` and verify color-blocking PNGs.
- **HR-MODEL-04 (P2 — Fur/groom & rigging not yet executed on B005-B)**: Per §13, base meshes were strictly evaluated *without* fur so hair could not hide defects. Next step: apply Clean Room fur groom + armature on top of Mode D Hybrid once HR-MODEL-03 is fixed.
- **HR-MODEL-05 (P3 — `ael` CLI absent)**: `.ael/spec/modeling.k` was reviewed manually and not CLI-validated.
- **HR-MODEL-06 (P3 — GPL-3.0 distribution note)**: `.nine-agent/backends/blender-agent-bridge/` is strictly gitignored and out-of-tree; users installing from GitHub clone it separately per `INSTALLATION.md`.
