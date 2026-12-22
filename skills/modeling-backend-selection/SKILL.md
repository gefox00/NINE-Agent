# Modeling Backend Selection

Run `modeling_backend_status` and `modeling_route_task` before writing any modeling script.

| Task Type | Primary Backend | Polish / Companion | Rationale |
|---|---|---|---|
| Organic continuous forms (skull/muzzle, blended torso/neck, smooth tail) | `blender_agent_bridge` (SDF) | `blender_native` | Closed watertight `uniform` / `adaptive_dual` SDF blends; digest-tracked updates |
| Parametric/procedural/repeatable (loft, spline, branches, URDF/IFC/STL) | `sand3d` (Apache-2.0) | `blender_native` | 2–6× fewer tokens than raw `bpy`; deterministic `fingerprint()` |
| Organic + parametric combined | `hybrid` | `blender_native` | Combine BAB SDF masses with sand3d lofts/branches; polish in Blender Native |
| Precision CAD / 3D-print tolerances | `solidcraft` | `blender_native` | Dimensional constraints and engineering drawings |
| Rigging, animation, shaders, fur groom, final renders | `blender_native` | — | Full Blender 5.3.1 feature set |

Clean Room (`generate` / `reference`): technical docs in RAG are allowed; existing `.blend`/`.glb` reuse is forbidden.
