# Mesh QA References

## Welded vs raw manifold counts

Importing a `.glb` into Blender splits UV/normal seams. Raw `non_manifold`
and `boundary` counts therefore overstate defects. Always weld
(`dist=1e-5`) before reporting surface manifold integrity.

## World-space dimensions

Use `bound_box @ matrix_world`, not raw accessor bounds, for `world_size_m`.
Accessor bounds ignore node transforms.

## Honest visual evaluation

Do NOT claim visual evaluation passed unless an active VLM actually
inspected the PNGs. `vision_eval_image` reports `evaluated: false` when
the VLM is unloaded — report that honestly.
