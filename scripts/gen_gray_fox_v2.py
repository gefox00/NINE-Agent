import json, urllib.request, base64, time, sys
from pathlib import Path

BASE = "http://192.168.0.20:7860/sdapi/v1/txt2img"

def gen(seed, out, prompt, negative, width=1024, height=1024, steps=30, cfg=7.0, sampler="DPM++ 2M Karras"):
    payload = {"prompt": prompt, "negative_prompt": negative, "width": width, "height": height,
               "steps": steps, "cfg_scale": cfg, "sampler_name": sampler, "seed": seed,
               "batch_size": 1, "n_iter": 1}
    req = urllib.request.Request(BASE, data=json.dumps(payload).encode(), headers={"Content-Type": "application/json"})
    t = time.time()
    with urllib.request.urlopen(req, timeout=300) as r:
        d = json.load(r)
    print("seed", seed, "elapsed", round(time.time() - t, 1), flush=True)
    Path(out).parent.mkdir(parents=True, exist_ok=True)
    Path(out).write_bytes(base64.b64decode(d["images"][0]))
    print("saved", out)

if __name__ == "__main__":
    cfg = json.loads(Path(sys.argv[1] if len(sys.argv) > 1 and sys.argv[1].endswith(".json") else "artifacts/gray-fox/prompts_R0.3.json").read_text(encoding="utf-8"))
    stage = cfg["stages"]["combined"]
    seeds = [int(x) for x in sys.argv[1:] if not x.endswith(".json")] or [31, 32, 33]
    tag = Path(sys.argv[1]).stem.replace("prompts_", "") if len(sys.argv) > 1 and sys.argv[1].endswith(".json") else "R0.3"
    for s in seeds:
        gen(s, f"artifacts/gray-fox/gray_fox_{tag}_combined_seed{s}_v2.png",
            stage["prompt"], cfg["negative"], steps=stage["steps"], cfg=stage["cfg_scale"],
            sampler=stage["sampler"])
