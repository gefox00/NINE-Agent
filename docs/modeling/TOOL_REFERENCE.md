# Modeling Backend Tool Reference

Every tool listed below is verified in source code and tested live.

## Native Rust Tools (`ToolCategory::Maker`, `crates/nine-tools/src/modeling_router.rs`)

| Tool | Risk / Side Effect | Purpose |
|---|---|---|
| `modeling_backend_status` | `ReadOnly` / `None` | Probes real on-disk availability, licenses, isolation paths, strengths, and limits for `blender_native`, `blender_agent_bridge`, `sand3d`, and `solidcraft`. |
| `modeling_route_task` | `ReadOnly` / `None` | Deterministically selects `primary`, optional `polish`, `fallback`, and Clean Room policy from `prompt` + `workflow_mode`. Zero LLM tokens. |
| `modeling_compile_semantic` | `SystemAction` / `WorkspaceFile` | Compiles a compact semantic spec (`animal_tail`, `curved_taper`, `skull_muzzle`, `limb`, `torso_neck`, `branching_organic`, `branch_tree`, `curved_vase`, `smooth_blend`, `sphere`, `capsule`) via `blender_agent_bridge` or `sand3d`. Enforces Clean Room path rejection, 180s timeout, `CancellationToken`, and workspace path containment. |

## `bab` stdio MCP Server (`scripts/bab_shape_mcp.py`)

| Tool | Purpose |
|---|---|
| `bab_status` | Reports Blender version, Shape Program schema v1, 8 node types, 3 boolean ops, and hard bounds. |
| `bab_compile_shape_program` | Compiles explicit Shape Program V1 JSON (`uniform` or `adaptive_dual`) to `.blend` + `.glb` with `bmesh` manifold QA. |
| `bab_compile_semantic_shape` | Translates unified semantic spec into Shape Program V1 and compiles it. |
| `bab_inspect_shape_program` | Reads stored canonical JSON, mesh counts, and digest integrity warnings from a `.blend`. |
| `bab_update_shape_program` | Recompiles an existing shape-program object while preserving transform, materials, and modifiers. |
| `bab_sample_shape_program_sdf` | Non-mutating probe of up to 512 object-local points (`<= 0` = inside). |

## `sand3d` stdio MCP Server (`scripts/sand3d_mcp.py`)

| Tool | Purpose |
|---|---|
| `sand3d_status` | Reports `sand3d` version (`1.8.0`), source fingerprint (`f48355196f43668b`), `bpy` version (`5.2.6 LTS`), and `94` public verbs. |
| `sand3d_api_lookup` | Searches exact `sand3d` signatures and first-line docstrings on demand (max 30 hits). |
| `sand3d_run_program` | Executes Python defining `build(s3d)`, exports `.glb`/`.blend`/`.stl`/`.obj`/`.usda`/`.urdf`, and returns QA metrics + SHA-256. |
| `sand3d_compile_semantic_shape` | Translates unified semantic spec (metres) to `sand3d` (mm) and exports `.glb` + `.blend`. |

## Shared QA & Rendering Helper
- `scripts/render_glb_workbench.py -- <glb> <out_dir>`: Computes real `bound_box @ matrix_world` dimensions, raw & welded (`dist=1e-5`) non-manifold/boundary counts, and renders 5-angle Workbench Studio PNGs (`front`, `side`, `back`, `top`, `perspective`).
