# Procedural Modeling (sand3d 1.8.0, Apache-2.0)

`sand3d` uses **millimetres internally** and exports **metres** (`.glb`, `.urdf`, `.usda`, `.ifc`, `.obj`, `.stl`).
Always use `sand3d_api_lookup` on demand rather than dumping the full 11k-token API docs into context.

## Verified Verb Rules (Tested Live on `sand3d==1.8.0` / `bpy 5.2.6 LTS`)
- `s3d.transform(ob, x=0, y=0, z=0, rx=0, ry=0, rz=0)` — use `rx=-90`, NOT `rotate=`.
- `s3d.branches(...)` returns an iterable of `_Axis` objects (not a 2-tuple):
  ```python
  axes = s3d.branches(260, 56, levels=2, children=3, angle=38, seed=7, wander=8, droop=6)
  parts = [s3d.wire(a.name, a.path, a.d) for a in axes]
  root = s3d.join(parts[0], *parts[1:]) if len(parts) > 1 else parts[0]
  ```
- `s3d.loft("name", s3d.station(z, w, d, x=0, y=0), ..., tip="round")` — smooth capped organic loft.
- `s3d.spline([(0,0,0),(0,140,60),(0,320,20),(0,480,-50)])` + `s3d.sweep("s", s3d.circle(60), p, scale=0.35)` — smooth curved taper.
- `s3d.blend(a, b, r=45)` — voxel smooth fusion returning a closed manifold mesh (`non_manifold=0`).
- `s3d.smooth(ob)` + `s3d.material(ob, "velvet", color="#c66931", roughness=0.88)`.

## Verified Tool Call
```json
{
  "tool": "modeling_compile_semantic",
  "arguments": {
    "backend": "sand3d",
    "workflow_mode": "generate",
    "semantic_spec": {"name": "vase_01", "semantic_type": "curved_vase", "base_radius": 0.06, "height": 0.28}
  }
}
```
