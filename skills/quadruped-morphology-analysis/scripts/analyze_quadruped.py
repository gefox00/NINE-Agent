#!/usr/bin/env python3
"""Generic quadruped morphology analysis (R2/R3/R4/R5).

Species-agnostic: border-color flood-fill segmentation -> largest component
mask -> bbox/aspect/fill + masked-only colour stats. Landmarks are NOT
auto-detected from a single photo (unreliable); they are emitted as
`unmeasured` unless supplied via --landmarks JSON. No value is guessed.
Deps: numpy, Pillow, scikit-image.
"""
import argparse, json, sys
from pathlib import Path
import numpy as np
from PIL import Image
from scipy import ndimage
from skimage import measure, morphology

LANDMARKS = ["head_length","head_width","head_height","muzzle_length","muzzle_width",
 "muzzle_height","ear_length","ear_width","inter_ear_distance","ear_tilt_deg",
 "trunk_length","trunk_width","trunk_height","shoulder_height","hip_height",
 "front_leg_length","hind_leg_length","tail_length","tail_base_diameter",
 "tail_tip_diameter","eye_position","inter_eye_distance","eye_tilt_deg"]

def segment(path, tol=28.0):
    im = np.asarray(Image.open(path).convert("RGB")).astype(np.float32)
    h, w, _ = im.shape
    border = np.concatenate([im[0], im[-1], im[:, 0], im[:, -1]])
    bg = np.median(border, axis=0)
    dist = np.linalg.norm(im - bg, axis=2)
    fg = dist > tol
    fg = morphology.closing(fg, morphology.disk(3))
    fg = morphology.opening(fg, morphology.disk(2))
    lab = measure.label(fg)
    if lab.max() == 0:
        raise ValueError("no foreground found")
    sizes = np.bincount(lab.ravel()); sizes[0] = 0
    mask = lab == int(np.argmax(sizes))
    mask = ndimage.binary_fill_holes(mask)
    ys, xs = np.where(mask)
    return im, mask, (int(xs.min()), int(ys.min()), int(xs.max()), int(ys.max()))

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("images", nargs="+")
    ap.add_argument("--out", required=True)
    ap.add_argument("--tol", type=float, default=28.0)
    ap.add_argument("--landmarks", help="JSON {image_name: {key: value}} human-measured")
    ap.add_argument("--species", default="unspecified")
    ap.add_argument("--min-fill", type=float, default=0.0,
                    help="flag (not drop) images with fill_ratio below this")
    a = ap.parse_args()
    supplied = json.loads(Path(a.landmarks).read_text(encoding="utf-8")) if a.landmarks else {}
    results = []
    for p in a.images:
        im, mask, bbox = segment(p, a.tol)
        h, w = mask.shape
        bw, bh = bbox[2]-bbox[0]+1, bbox[3]-bbox[1]+1
        px = im[mask]
        lm = {}
        for k in LANDMARKS:
            v = supplied.get(Path(p).name, {}).get(k)
            lm[k] = {"value": v, "status": "measured" if v is not None else "unmeasured",
                     "source": "human_landmark" if v is not None else None,
                     "method": "manual_landmark" if v is not None else None,
                     "confidence": 0.8 if v is not None else None, "estimated": False}
        results.append({
            "image": str(p), "species": a.species,
            "segmentation": {"method": "border_median_flood_threshold+closing/opening+largest_component+fill_holes",
                             "tolerance": a.tol, "mask_pixels": int(mask.sum()),
                             "bbox_xyxy": list(bbox), "bbox_width_px": bw, "bbox_height_px": bh,
                             "aspect_w_over_h": round(bw/bh, 4), "fill_ratio": round(float(mask.sum()/(bw*bh)), 4),
                             "background_excluded": True, "segmentation_warning": round(float(mask.sum()/(bw*bh)), 4) < a.min_fill},
            "masked_color": {"mean_rgb": [round(float(x),1) for x in px.mean(0)],
                             "median_rgb": [round(float(x),1) for x in np.median(px,0)],
                             "note": "computed inside mask only (R2)"},
            "landmarks": lm,
            "separated_factors": {"species_traits": "see species_traits block",
                                  "individual_variation": "unmeasured", "pose": "unmeasured",
                                  "camera_angle": "unmeasured", "fur_density": "unmeasured",
                                  "deformation": "unmeasured"},
        })
    out = {"schema": "quadruped-morphology/1.0", "species": a.species,
           "species_traits": {"source": "knowledge doc_id 99 (gray-fox, R1-corrected)",
                              "short_legs_long_trunk": True, "muzzle": "short, pointed tip",
                              "leg_color": "reddish-brown dominant", "eye_to_mouth_black_marking": True,
                              "dorsal_black_line_to_tail_tip": True, "dorsal_gray": "mottled/frosted, not flat",
                              "tail": "gray base, black tip"},
           "images": results}
    Path(a.out).parent.mkdir(parents=True, exist_ok=True)
    Path(a.out).write_text(json.dumps(out, indent=2, ensure_ascii=False), encoding="utf-8")
    print(f"wrote {a.out}: {len(results)} images, all landmarks unmeasured unless supplied")
if __name__ == "__main__":
    sys.exit(main())
