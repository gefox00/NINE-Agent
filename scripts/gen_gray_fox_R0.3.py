import json, urllib.request, base64, time, sys
from pathlib import Path

BASE = "http://192.168.0.20:7860/sdapi/v1/txt2img"

def gen(seed, out, prompt, negative_prompt, width=1024, height=1024, steps=30, cfg=7.0, sampler="DPM++ 2M"):
    payload = {
        "prompt": prompt,
        "negative_prompt": negative_prompt,
        "width": width, "height": height, "steps": steps, "cfg_scale": cfg,
        "sampler_name": sampler, "seed": seed, "batch_size": 1, "n_iter": 1,
    }
    req = urllib.request.Request(BASE, data=json.dumps(payload).encode(),
                                 headers={"Content-Type": "application/json"})
    t = time.time()
    with urllib.request.urlopen(req, timeout=300) as r:
        d = json.load(r)
    print("seed", seed, "elapsed", round(time.time() - t, 1), flush=True)
    img = base64.b64decode(d["images"][0])
    Path(out).parent.mkdir(parents=True, exist_ok=True)
    open(out, "wb").write(img)
    print("saved", out, len(img), flush=True)

if __name__ == "__main__":
    cfg = json.loads(Path("artifacts/gray-fox/prompts_R0.3.json").read_text(encoding="utf-8"))
    stage = cfg["stages"]["combined"]
    seeds = [int(x) for x in sys.argv[1:]] or list(range(11, 21))
    for s in seeds:
        gen(s, f"artifacts/gray-fox/gray_fox_R0.3_combined_seed{s}.png",
            stage["prompt"], stage["negative"], stage["width"], stage["height"],
            stage["steps"], stage["cfg_scale"], stage["sampler"])
