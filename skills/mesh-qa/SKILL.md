# Mesh QA

## Critical Check: Raw vs Welded GLB Manifold Counts
Importing `.glb` directly into Blender splits UV/normal seams, inflating raw `non_manifold` edge counts.
Always weld (`dist=1e-5`) before reporting surface manifold integrity:

```powershell
blender -b --factory-startup --disable-autoexec --python skills/mesh-qa/scripts/render_glb_workbench.py -- <model.glb> <out_dir>
```

The script emits:
- `world_size_m` (real `bound_box @ matrix_world`, NOT raw accessor bounds)
- `raw.{verts,faces,non_manifold,boundary}`
- `welded.{verts,tris,non_manifold,boundary}`
- 5 studio Workbench PNGs (`front`, `side`, `back`, `top`, `perspective`)

Do NOT claim visual evaluation passed unless an active VLM actually inspected the PNGs (`vision_eval_image` reports `evaluated: false` when VLM is unloaded).
