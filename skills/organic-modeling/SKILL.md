# Organic Modeling (Blender Agent Bridge SDF)

Use Implicit Shape Programs instead of chaining disconnected primitive spheres/cones.

## Rules
1. Always block out **base silhouette masses BEFORE fur/groom** — never hide shape flaws with hair.
2. Connect cranium + cheeks + nasal bridge + muzzle via smooth SDF `union` (`blend: 0.03–0.045`).
3. Build tails and limbs using `sweep` with variable `radii` along curved centerlines (never beaded spheres).
4. Start in `meshing_mode: "uniform"` (`resolution: 28–36`) while iterating proportions; switch to `"adaptive_dual"` (`base_depth: 4, max_depth: 6–7`) once proportions stabilize (~71% fewer vertices verified).
5. In Clean Room (`workflow_mode: "generate"`), existing `.blend`/`.glb` meshes are strictly forbidden.

## Verified Tool Call
```json
{
  "tool": "modeling_compile_semantic",
  "arguments": {
    "backend": "blender_agent_bridge",
    "workflow_mode": "generate",
    "resolution": 32,
    "semantic_spec": {
      "name": "fox_tail",
      "semantic_type": "animal_tail",
      "centerline": [[0,0,0],[0,0.16,0.06],[0,0.34,0.02],[0,0.50,-0.05]],
      "cross_sections": [
        {"position": 0.0, "radius": 0.045},
        {"position": 0.35, "radius": 0.075},
        {"position": 0.72, "radius": 0.060},
        {"position": 1.0, "radius": 0.014}
      ]
    }
  }
}
```

## Direct MCP Tools (`bab` server, out-of-tree GPL-3.0-or-later)
- `bab_status`, `bab_compile_shape_program`, `bab_compile_semantic_shape`, `bab_inspect_shape_program`, `bab_update_shape_program`, `bab_sample_shape_program_sdf`.
