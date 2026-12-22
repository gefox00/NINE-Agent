# RX-79[G] Ez-8 — Proportion & QA Checklist (read-only)

> **Frozen baseline:** `.nine-agent/artifacts/blender_ez8_224140.glb`
> **Baseline fingerprint (verified 2026-12-22 run):** 513,136 bytes, SHA-256
> `79c8cd19899f0cdf2436932db60dec432e4033be0f26678bf3dddae69ce22aab`
> **Reference:** `docs/integrations/HARD_ROAST_REVIEW.md` (HR defects §2, §15, §18)
> **Rule:** NEVER open/save/export over the GLB. Import only into a temporary,
> non-persistent Blender session (`--background`, no `.blend` save, no
> `transform_apply`, no material edits). Re-hash before and after; mismatch = FAIL.

## Canonical specs (research dependency, primary source note.com/templa_nakamura)

| Field | Value | Tolerance / note |
|---|---|---|
| Overall / head height | 18.0 m | World-space Z extent; see §A |
| Base weight | 51.5 t | Documentation only — not measurable from GLB |
| Full-loaded weight | 71.7 t | Documentation only |
| Generator output | 1,380 kW | Documentation only |
| Total thruster output | 52,000 kg | Documentation only |
| Armor | Luna Titanium Alloy; Super-Hard Steel Alloy (chest) | Material naming only |

## A. Proportions (world-transformed, NOT raw accessor bounds)

- [ ] A1 Import read-only; compute world-space bounding box via `bound_box` ×
      `matrix_world` (see `scripts/ez8_readonly_qa.py --blender-mode`). Raw accessor
      `min/max` aggregation is **known-wrong** (HR §15: `ez8_v4` 1.015×1.090×1.868 m
      in Blender vs 0.48×0.56×0.42 m raw). Any report using raw bounds = FAIL.
- [ ] A2 Height ≈ 18.0 m (record actual; flag if outside ±5% without a
      documented scale decision). Record X/Y extents alongside — do not infer
      height from a single axis.
- [ ] A3 Head height vs overall height ratio recorded; head, torso, pelvis,
      upper/lower leg, upper/lower arm, shield, backpack measured per-part in
      world space and tabulated (module `proportions` in the script).
- [ ] A4 Symmetry: left/right arm & leg extents within 2% (or documented
      asymmetry, e.g. shield side). Ground contact: lowest vertex Z ≈ 0.
- [ ] A5 No part floats / intersects implausibly: shield bracket flush to arm
      (HR §6 regression — `transform_apply(scale=True)` displaced `ShieldHandle`).

## B. Materials & appearance

- [ ] B1 Every material has non-default `diffuse_color` (HR §6: unset → flat grey
      in Workbench). Script reports materials with diffuse == (0.8,0.8,0.8,1) or
      unset base color as WARN/FAIL.
- [ ] B2 Color-blocking present in a Workbench/material-preview render (front +
      perspective). VLM review is **inactive** on BALANCED profile (HR §18) —
      record `evaluated: false` honestly; do not claim VLM pass.
- [ ] B3 Material count matches baseline expectation (architect: 7 materials,
      45 meshes / 45 nodes — re-verify, do not assume).

## C. Structure / integrity

- [ ] C1 GLB header: magic `glTF`, version 2; JSON chunk parses.
- [ ] C2 Mesh/node/material counts recorded; missing/duplicate node names flagged.
- [ ] C3 No empty meshes, no NaN/Inf in accessor min/max, all accessor indices
      within buffer bounds (pure-Python check in script, no Blender needed).
- [ ] C4 Transforms: record non-identity node transforms; any fix must be done
      on a **copy**, never by applying transforms to the frozen file.

## D. Process / provenance

- [ ] D1 SHA-256 + size recorded before and after every QA run; identical.
- [ ] D2 No `.blend` saved, no export written over the source path; outputs go
      to a separate `artifacts/ez8_qa/<timestamp>/` directory.
- [ ] D3 Findings cite HR section (§6, §15, §18) where applicable; unverified
      claims (e.g. weight/thruster) marked documentation-only.
- [ ] D4 Blender version recorded (architect baseline: 5.3.1). If Blender is
      not on PATH, run only the pure-Python structural checks and mark
      world-space proportions as `NOT_RUN — Blender unavailable`.

## Verdict

PASS only if A1–A5, B1, C1–C3, D1–D2 pass and B2/D4 limitations are recorded.
Any hash change, raw-bounds measurement, or transform-apply on the source = FAIL.
