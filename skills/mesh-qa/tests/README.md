# Mesh QA Tests

Structural checks (run via `skill_test mesh-qa`):

- `SKILL.md` exists and references `skills/mesh-qa/scripts/render_glb_workbench.py`.
- `scripts/render_glb_workbench.py` exists and is byte-identical to the
  workspace root copy `scripts/render_glb_workbench.py` (hash check).
- `manifest.json` parses and `lifecycle` is `active`.

Manual check: run the example command on a known GLB and confirm the
welded counts and 5 PNGs are produced.
