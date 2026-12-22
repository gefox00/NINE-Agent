# Organic Modeling Backend Architecture

## Design Goal
Stop forcing the LLM (`Muse-Glimmer-1.5-30B-INT4-Q4_K`) to emit hundreds of raw `bpy` operators and vertex coordinates. Instead:
- **SEPT / HIVE** understands morphology, proportions, and Clean Room constraints, emitting compact **semantic shape specs** (`centerline`, `cross_sections`, `continuity`, `symmetry`, `blend`, `snout_length`).
- **Specialized backends** execute the deterministic geometry math (SDF evaluation, marching tetrahedra, adaptive QEF dual contouring, spline/loft/voxel blends, branching axes).
- **Blender Native** handles finishing (materials, rigging, animation, fur grooming, final Workbench/Cycles rendering).

```mermaid
flowchart LR
    U["User / HIVE Architect"] --> R["ModelingBackendRouter (modeling_router.rs)"]
    R -->|"Organic SDF masses"| BAB["bab_shape_mcp.py -> BAB 0.5.6 (GPL-3.0, out-of-tree)"]
    R -->|"Parametric / loft / branches"| S3D["sand3d_mcp.py -> sand3d 1.8.0 (Apache-2.0, bpy 5.2 venv)"]
    R -->|"Precision CAD / tolerances"| SC["SolidCraft (external)"]
    R -->|"Materials / rig / groom / render"| BN["Blender Native 5.3.1 (CLI subprocess)"]
    BAB --> QA["render_glb_workbench.py (welded + raw QA + 5-angle PNG)"]
    S3D --> QA
    BN --> QA
```

## License & Process Isolation
- **`NINE-Agent` (MIT)** contains **zero GPL-3.0 source** from Blender or `blender-agent-bridge`.
- **`bab_shape_mcp.py`** (MIT) runs `claude_blender.shape_program*` strictly out-of-tree in headless Blender `-b --factory-startup --disable-autoexec`.
- **`sand3d_mcp.py`** (MIT) runs `sand3d==1.8.0` (`Apache-2.0`) inside `.nine-agent/venvs/sand3d/` (`bpy 5.2.6 LTS`), completely isolated from Steam Blender `5.3.1`.

## Clean Room & AEL Enforcement (`.ael/spec/modeling.k`)
Five workflow modes: `generate`, `reference`, `modify`, `assemble`, `reuse`.
- In `generate` and `reference`, `check_clean_room_forbidden_asset()` rejects references to existing meshes (`Kohaku_RedFox`, `Kohaku_Motions`, `fox_model.glb`, `SEPT-B003.glb`, `red_fox.glb`, `red_fox_summer_rigged.glb`, `blender_ez8_224140.glb`).
- Technical documentation in RAG (`asset_kind: "technical_doc"`) remains allowed during Clean Room runs.

## HIVE Role Collaboration (When Active)
- `Architect`: morphology & proportion spec (locked acceptance criteria)
- `Modeler`: backend execution via `modeling_compile_semantic` (`blender_scene:<name>` exclusive lock)
- `Vision Analyst`: reference vs 5-angle PNG inspection (honest VLM availability check)
- `Reviewer` / `QA`: welded manifold QA via `render_glb_workbench.py` + Clean Room audit

## Muse Glimmer Token Optimization
- Only **3 compact native tools** were added (`101 → 104` total), gated behind `ToolCategory::Maker` in `ExecutionMode::Auto`.
- `sand3d_api_lookup` fetches signatures on demand instead of injecting all 11,655 tokens of `sand3d/docs/api.md` into every prompt.
- Unified semantic specs require ~50–150 tokens instead of 1,500+ tokens of raw `bpy` boilerplate.
