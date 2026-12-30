import json, urllib.request, base64, time, sys
from pathlib import Path

BASE = "http://192.168.0.20:7860/sdapi/v1/txt2img"

def gen(seed, out, prompt, negative, width=512, height=512, steps=25, cfg=7.0, sampler="DPM++ 2M"):
    # SD.Next: Karras is a sampler option, not part of the sampler name.
    payload = {"prompt": prompt, "negative_prompt": negative, "width": width, "height": height,
               "steps": steps, "cfg_scale": cfg, "sampler_name": sampler, "seed": seed,
               "batch_size": 1, "n_iter": 1, "karras": True}
    req = urllib.request.Request(BASE, data=json.dumps(payload).encode(), headers={"Content-Type": "application/json"})
    t = time.time()
    with urllib.request.urlopen(req, timeout=300) as r:
        d = json.load(r)
    print("seed", seed, "elapsed", round(time.time() - t, 1), flush=True)
    Path(out).parent.mkdir(parents=True, exist_ok=True)
    # SD.Next may return JPEG bytes despite a .png filename; re-encode as real PNG.
    from io import BytesIO
    from PIL import Image
    img = Image.open(BytesIO(base64.b64decode(d["images"][0]))).convert("RGB")
    img.save(out, format="PNG")
    print("saved", out)

if __name__ == "__main__":
    cfg_path = sys.argv[1] if len(sys.argv) > 1 and sys.argv[1].endswith(".json") else "artifacts/gray-fox/prompts_R0.5.json"
    cfg = json.loads(Path(cfg_path).read_text(encoding="utf-8"))
    stage = cfg["stages"]["combined"]
    seeds = [int(x) for x in sys.argv[1:] if not x.endswith(".json")] or [41]
    tag = Path(cfg_path).stem.replace("prompts_", "")
    for s in seeds:
        gen(s, f"artifacts/gray-fox/gray_fox_{tag}_combined_seed{s}.png",
            stage["prompt"], cfg["negative"], width=stage.get("width", 512), height=stage.get("height", 512),
            steps=stage["steps"], cfg=stage["cfg_scale"], sampler=stage["sampler"])
