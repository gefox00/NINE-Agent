# Modeling Backend Research — Blender Agent Bridge & sand3d

Audited directly from shallow clones of official upstream repositories on **2026-12-23 JST**. Zero APIs are assumed from READMEs alone; every capability below was verified in source code.

## 1. Blender Agent Bridge

| Field | Verified Value |
|---|---|
| Official Repo | `https://github.com/CallMeJones/blender-agent-bridge` |
| Maintainer / Package | Michael (`blender-bridge` v`0.5.6`, addon ID `claude_blender`) |
| Latest Commit Audited | `407a7d479a377c754c3582d3f68549aaf90e81d0` (2026-10-11, *"Improve retopology fidelity and add reconstruction skill"*) |
| License | **`GPL-3.0-or-later`** (strictly out-of-tree subprocess/MCP integration only; zero GPL source copied into MIT `NINE-Agent`) |
| Python / Blender | Python `>=3.10`, Blender `>=4.2.0` (no max-version cap; CI covers 4.2 / 4.5 / 5.1; tested locally on **5.3.1**) |
| External Dependencies | **None** (`dependencies = []` in `pyproject.toml`; pure Python stdlib + Blender `bpy`) |
| Registered Tools | **226** `handler_key` tool definitions across 15 domain files (`addon/claude_blender/tool_registry/domains/`) |
| MCP Architecture | 5-tool gateway (`blender_bridge_status`, `blender_tool_catalog`, `search_blender_tools`, `get_blender_tool_schema`, `invoke_blender_tool`) via console script `blender-bridge = claude_blender.mcp_runtime.server:main` talking to `127.0.0.1` GUI add-on |
| External Paid/API Deps | Optional providers exist (Poly Haven, Sketchfab, Tripo, Meshy, local TripoSR) — **all disabled/unused** in our local-first setup |
| Local Offline Support | **Yes** — Implicit Shape Programs (`shape_program.py`, `shape_program_adaptive.py`, `shape_program_scene.py`) run 100% locally with zero network/external providers |

### Verified Implicit Shape Program API (`docs/IMPLICIT_SHAPE_PROGRAMS.md` + source)
- **`compile_shape_program`** (`shape_program_scene.py:133`): validates graph, evaluates SDF, extracts closed watertight mesh (`uniform` marching tetrahedra OR `adaptive_dual` sparse-octree QEF dual contouring), stores canonical JSON + digest + compile stats on the Blender object.
- **`inspect_shape_program`** (`shape_program_scene.py:239`): returns stored graph, semantic summary, mesh counts, and digest-integrity warnings.
- **`update_shape_program`** (`shape_program_scene.py:286`): recompiles an existing shape object while preserving transform, materials, and modifiers (refuses shape-key meshes).
- **`sample_shape_program_sdf`** (`tool_handlers/modeling.py:110`): pure non-mutating probe of up to 512 object-local points returning signed distances (`<= 0` inside) and digest.
- **Verified Primitives (`SUPPORTED_NODE_TYPES`)**: `sphere`, `ellipsoid`, `box`, `capsule`, `cylinder`, `torus`, `superquadric`, `sweep` (variable `radii`, optional `cross_sections` and `cross_section_rotations`).
- **Verified Operations**: `union`, `subtract`, `intersect` + smooth `blend`, targeted booleans (`target_ids`), hierarchical `parent_id`.
- **Hard Bounds (`shape_program.py`)**: `MAX_NODES=64`, `MAX_SWEEP_POINTS=64`, `MIN/MAX_RESOLUTION=8..96`, `MAX_GRID_SAMPLES=950_000`, `MAX_SDF_EVALUATIONS=64_000_000`, `MAX_OUTPUT_VERTICES=750_000`, `MAX_OUTPUT_FACES=1_500_000`, adaptive depths `3..9` (max 16 refinement regions).
- **Real Constraint Found**: Official MCP gateway requires an open Blender GUI add-on socket. For headless batch execution in `NINE-Agent`, our MIT adapter invokes the out-of-tree `claude_blender.shape_program*` modules inside `blender -b --factory-startup --disable-autoexec` via `PYTHONPATH`.

## 2. sand3d (Sandflow)

| Field | Verified Value |
|---|---|
| Official Repo | `https://github.com/Sandflow-ai/sand3d` |
| Developer / Docs | Sandflow (`https://sandflow.ai/sand3d/`, `https://sand3d.sandflow.ai/`, PyPI `sand3d`) |
| Release / Commit Audited | **v`1.8.0`**, commit `b9d392fac95fc0f327190f7f816c79458b9aefff` (2026-12-18) |
| License | **`Apache-2.0`** (compatible with MIT via attribution) |
| Python / `bpy` Pins | `requires-python = ">=3.11,!=3.12.*,<3.14"`; `bpy>=4.5,<4.6` (Py 3.11) or `bpy>=5.2,<5.3` (Py 3.13) |
| External Dependencies | `bpy` (+ bundled `numpy`) only |
| MCP Support | **None built-in** (`NO_MCP_IN_SAND3D` verified across source/README/pyproject); requires thin stdio MCP adapter |
| External Paid/API Deps | **None** — 100% deterministic local execution |
| Exports (`assembly.py:export`) | `.glb`, `.urdf`, `.usda`, `.ifc`, `.obj`, `.stl` (lengths in mm internally, exported in metres) |

### Verified Organic & Procedural API (`src/sand3d/__init__.py` + guides)
- **Profiles**: `rect`, `circle`, `ellipse`, `slot`, `polygon`, `poly`, `arc`, `tangent_arc`, `spline`, `superellipse`, `station`, `text`, `offset`, `stroke`, `wrap`, `mirror`
- **Solids & Implicit**: `extrude`, `revolve`, `sweep(name, profile, path, scale=1, twist=0, frenet=False, *, tip="round", rings=0)`, `loft(name, *sections, follow=False, loop=False, tip="round", rings=0)`, `body`, `hull`, `field(name, size, density, *, cell, level=0, min_component_cells=3)`, `noise(x, y, z, seed=0, kind="perlin")`, `waves(...)`, `fill`, `wire`, `helix`, `spiral`, `box`, `cylinder`, `tube`, `cone`, `sphere`, `wedge`, `torus`, `dome`
- **Edits & Organic Blending**: `blend(ob, *others, r, step=None)`, `dent`, `displace`, `bend`, `twist`, `taper`, `fillet`, `chamfer`, `soften`, `shell`, `cut`, `join`, `intersect`, `split`, `smooth`
- **Structure & Nature**: `branches(length, d, levels=3, children=3, attach=(0.45, 0.9), angle=45, ...)`, `phyllotaxis`, `scatter`, `along`, `vary`, `tufts(name, sites, height, width, blades=5, lean=20, ...)`, `material`, `pattern`, `texture`, `joint`, `pose`, `seat`, `group`, `assembly`, `fingerprint()`
- **Real Constraint Found**: `pyproject.toml` pins `bpy>=5.2,<5.3` on Python 3.13, whereas local Steam Blender is **5.3.1**. Therefore we install `sand3d==1.8.0` into an **isolated `uv` Python 3.13 venv** (`.nine-agent/venvs/sand3d/`) so official `bpy 5.2` runs cleanly without touching Steam Blender 5.3.1.

## 3. Existing Local Environment Compatibility
- **OS**: Windows 11 (build `10.0.26300`), RAM `46.2 GiB` free / `63.7 GiB` total
- **GPUs**: RTX 4070 Ti SUPER 16GB (`14.6 GiB` free idle), RTX 3060 12GB (`12.1 GiB` free idle)
- **Blender**: Steam `5.3.1` (`2026-12-08`, bundled Python `3.13.13`)
- **System Python**: `3.13.17` (`uv` available), `3.14.11`, `3.12.10`, `3.11.9`, `3.10.11`
- **SolidCraft**: Installed at `C:\Program Files\SolidCraft\solidcraft.exe`
- **Existing MCP (`mcp.json`)**: `huggingface` (Streamable HTTP, enabled, read-only), `tunasync-unity-mcp` & `coplay-unity-mcp` (disabled). Zero port/addon conflict with out-of-tree headless adapters.
- **Pre-existing dirty files preserved**: `skills/procedural-character-modeling/presets/summer_red.json`, `scripts/generate_fox.py`, `benchmarks/SEPT-B003/`.
- **Clean Room Boundary**: `benchmarks/SEPT-B003/references/` contains real Red Fox photos (`_quarantine_non_fox/` excluded). Existing `.blend`/`.glb` assets (`Kohaku_*.blend`, `fox_model.glb`, `SEPT-B003.glb`, `blender_ez8_*.glb`) are strictly forbidden in Clean Room runs and never modified.
