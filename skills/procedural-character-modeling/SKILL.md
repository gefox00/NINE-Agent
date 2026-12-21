# Procedural Character Modeling Skill (Clean-Room Quadruped Fox)

## Purpose
Generate original, organic quadruped fox characters directly inside a **fresh Blender scene** using pure mathematical Loft/Sweep cross-sections — **zero copying or linking of any external `.blend` file** (including `Kohaku_RedFox.blend`).

## Key Capabilities
- **Curved Loft/Sweep Geometry (`create_loft_mesh`)**: closed manifold quad loops with optional fur-ridge scallops, keel profiles, and smooth shading.
- **Organic Fox Anatomy**: arched spine torso, fluffy chest ruff, sculpted cranium & downward canine muzzle, recessed ears with inner fur zones, glossy amber eyes, muscular thighs with hock bends, and 4-toe grounded paws (`Z_min ≈ 0.0`).
- **Configurable Multi-Tail Fan (`tail_count`: 1–9)**: non-interpenetrating cubic Bezier plush plumes with fanned azimuth spread, vertical wave offsets, tapered white tips, and per-tail articulated bone chains (`tail_bones_per_tail`).
- **IK Rig & Proximity Weights**: `Root -> Pelvis -> Spine -> Chest -> Neck -> Head -> Jaw`, `Ear.L/R`, 4 limbs with `IK.Paw.*` control bones and `IK` pose constraints, plus vertex-group skin weights computed directly by segment distance.
- **Dual Color Representation**: semantic multi-material slots (`Coat_Primary`, `Coat_Belly`, `Coat_Dark`, `Coat_Tip`, `Ear_Inner`, `Eye_Iris`, `Nose_Dark`) for fast Workbench renders **plus** smooth `CoatColor` vertex color attribute for Principled BSDF shading.
- **Automated Evaluation Loop**: computes grounding error, part connectivity (bbox overlap against torso/head/pelvis), left-right symmetry, non-manifold edges, quad ratio, silhouette proportions, bone/IK counts, and outputs 5-angle renders (`front`, `side`, `back`, `top`, `perspective`).

## Usage (Headless Blender)
```powershell
blender -b --factory-startup --python skills/procedural-character-modeling/scripts/generate_fox.py -- --preset presets/summer_red.json --out-dir artifacts/fox_summer
```

## Refinement Loop Contract
1. Inspect `metrics.json` and rendered views (`front.png`, `side.png`, `back.png`, `top.png`, `perspective.png`).
2. Identify measurable defects (grounding drift, thin waist, ear tilt, tail droop/overlap, muzzle steepness, neck gap).
3. Adjust preset JSON parameters or geometry profile factors — do NOT hand-edit vertices in the `.blend`.
4. Re-generate, compare `metrics.json` and renders, and record verification evidence.

## Safety & Licensing
- Executes strictly within user-approved workspace/output paths.
- Never modifies or disables `ApprovalMode` or reads unrelated user `.blend` assets.
- All code and presets are clean-room procedural Python authored for Project SEPT.
