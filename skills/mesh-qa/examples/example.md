# Mesh QA Example

```powershell
blender -b --factory-startup --disable-autoexec --python skills/mesh-qa/scripts/render_glb_workbench.py -- <model.glb> <out_dir>
```

Expected outputs in `<out_dir>`:

- `world_size_m` (real `bound_box @ matrix_world`)
- `raw.{verts,faces,non_manifold,boundary}`
- `welded.{verts,tris,non_manifold,boundary}`
- 5 studio Workbench PNGs: `front`, `side`, `back`, `top`, `perspective`

Interpretation: judge manifold integrity from the **welded** counts, not
the raw counts. If `vision_eval_image` reports `evaluated: false`, the
visual check was not performed — say so.
