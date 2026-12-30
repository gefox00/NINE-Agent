#!/usr/bin/env python3
"""Build fixed-condition gray-fox prompt variants (R0.3 / R1).

One factor changes per stage; seed/sampler/steps/CFG/size stay fixed.
Negative always bans muzzle guard / straps / armor and silver-fox traits.
"""
import json
from pathlib import Path

FIXED = {"seed": 11, "sampler": "DPM++ 2M Karras", "steps": 30, "cfg_scale": 7.0,
         "width": 1024, "height": 1024, "model": "approved_non_flux_dev"}
BASE = ("photograph of a gray fox (Urocyon cinereoargenteus), side profile, "
        "standing on plain background, full body, natural fur, detailed")
NEGATIVE = ("muzzle guard, muzzle strap, muzzle device, armor, helmet, collar, "
            "silver fox, melanistic black fox, all-black fur, flat gray fur, "
            "red fox, long legs, short trunk, white tail tip, cartoon, 3d render")
STAGES = {
    "baseline": BASE,
    "face": BASE + ", short pointed muzzle, short rounded ears, white cheeks, "
            "black marking from eye to mouth corner",
    "body": BASE + ", short legs, long trunk, long bushy tail",
    "color": BASE + ", mottled frosted gray back, reddish-brown legs and flanks, "
            "white underparts, black dorsal line continuing to black tail tip, "
            "gray tail base",
    "combined": BASE + ", short pointed muzzle, short rounded ears, white cheeks, "
            "black marking from eye to mouth corner, short legs, long trunk, "
            "long bushy tail, mottled frosted gray back, reddish-brown legs "
            "and flanks, white underparts, black dorsal line continuing to "
            "black tail tip, gray tail base",
}
def main():
    out = {"fixed": FIXED, "negative": NEGATIVE,
           "stages": {k: {"prompt": v, "negative": NEGATIVE, **FIXED} for k, v in STAGES.items()}}
    p = Path("artifacts/gray-fox/prompts_R0.3.json")
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(json.dumps(out, indent=2, ensure_ascii=False), encoding="utf-8")
    print(f"wrote {p}: {len(STAGES)} stages, fixed={FIXED}")
if __name__ == "__main__":
    main()
