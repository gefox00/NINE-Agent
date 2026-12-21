# procedural-character-modeling

Clean-room parametric quadruped fox generator for Blender 4.x / 5.x (verified on Blender 5.3.1).

## Structure
- `SKILL.md` — concise operational guide loaded on demand.
- `manifest.json` — metadata, lifecycle state, schema, and triggers.
- `scripts/generate_fox.py` — Loft/Sweep character builder, IK rig, multi-material + vertex color baker, multi-angle renderer, and quality evaluator.
- `presets/` — variant configurations (`summer_red.json`, `white_fox.json`, `winter_fox.json`, `seven_tail.json`, `nine_tail.json`).
- `references/anatomy_proportions.md` — canonical quadruped fox design ratios (no copied asset data).
- `tests/test_presets.py` — standalone JSON & contract sanity check.
- `CHANGELOG.md` — revision history.
