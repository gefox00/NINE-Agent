# Quadruped Morphology Analysis (R2/R3/R4/R5)

Species-agnostic morphology pipeline. Never guess a measurement: unmeasured
landmarks stay `unmeasured`. Species traits come from the Knowledge Base
(doc_id 99, gray fox, R1-corrected), not from image colour alone.

## Pipeline
1. **Segment** (`scripts/analyze_quadruped.py`): border-median background,
   colour-distance threshold, closing/opening, largest connected component,
   hole fill. All colour stats are computed **inside the mask only** (R2).
2. **Measure**: bbox, aspect ratio, fill ratio, masked mean/median RGB.
   Landmarks are emitted as `unmeasured` unless supplied via `--landmarks`
   JSON (human-measured). Single-photo auto-landmark detection is unreliable
   and is deliberately not attempted (R3).
3. **Separate factors** (R4): species traits / individual variation / pose /
   camera angle / fur density / deformation are separate fields; only
   species traits are populated from KB, the rest stay `unmeasured`.
4. **Validate** (R5): `python scripts/validate_morphology.py <json>` checks
   schema, that every landmark has a status, and that no `estimated` value
   is presented as measured.

## Usage
```powershell
python scripts/analyze_quadruped.py <images...> --species Urocyon_cinereoargenteus --out artifacts/gray-fox/morphology_R0.2.json
python scripts/validate_morphology.py artifacts/gray-fox/morphology_R0.2.json
```

## Known limits
- Fill ratio near 1.0 (e.g. ref_1: 0.978) likely means background leaked
  into the mask; treat its colour stats as suspect.
- Aspect ratios are pose/camera dependent; do not compare across poses
  without normalising.
