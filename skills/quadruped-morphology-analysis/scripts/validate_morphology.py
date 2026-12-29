#!/usr/bin/env python3
"""R5 validator for quadruped-morphology/1.0 JSON."""
import json, sys
from pathlib import Path

def main():
    d = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
    assert d["schema"] == "quadruped-morphology/1.0", "bad schema"
    assert d["images"], "no images"
    for img in d["images"]:
        s = img["segmentation"]
        assert s["background_excluded"] is True, img["image"]
        assert 0 < s["fill_ratio"] <= 1.0, img["image"]
        for k, v in img["landmarks"].items():
            assert v["status"] in ("measured", "unmeasured"), (img["image"], k)
            if v["status"] == "unmeasured":
                assert v["value"] is None and v["estimated"] is False, (img["image"], k)
            else:
                assert v["value"] is not None and v["source"], (img["image"], k)
    print(f"OK: {len(d['images'])} images, schema valid, no estimated-as-measured")
if __name__ == "__main__":
    sys.exit(main())
