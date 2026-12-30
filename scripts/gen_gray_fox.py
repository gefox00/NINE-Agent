import json, urllib.request, base64, time, sys

BASE = "http://192.168.0.20:7860/sdapi/v1/txt2img"

def gen(seed, out, prompt, negative_prompt, width=1024, height=1024, steps=25, cfg=7.0):
    payload = {
        "prompt": prompt,
        "negative_prompt": negative_prompt,
        "width": width, "height": height, "steps": steps, "cfg_scale": cfg,
        "sampler_name": "Euler a", "seed": seed, "batch_size": 1, "n_iter": 1,
    }
    req = urllib.request.Request(BASE, data=json.dumps(payload).encode(),
                                 headers={"Content-Type": "application/json"})
    t = time.time()
    with urllib.request.urlopen(req, timeout=300) as r:
        d = json.load(r)
    print("seed", seed, "elapsed", round(time.time() - t, 1))
    img = base64.b64decode(d["images"][0])
    open(out, "wb").write(img)
    print("saved", out, len(img))

PROMPT = (
    "full body side view of a gray fox (Urocyon cinereoargenteus), "
    "mottled silver-gray fur, reddish-brown flanks, black dorsal stripe along the back, "
    "black-tipped bushy tail, short rounded ears, slender legs, "
    "bare plain gray muzzle, plain unmarked face, bare nose, no facial markings, "
    "standing alert in natural forest clearing, photorealistic wildlife photography, "
    "detailed fur, natural daylight"
)
NEGATIVE = (
    "silver fox, melanistic, black fur, red fox, dog, wolf, horse, dinosaur, chimeric, "
    "extra legs, deformed, cartoon, illustration, anime, blurry, low quality, "
    "muzzle guard, muzzle mask, face mask, helmet, armor, strap, collar, harness, "
    "equipment, gear, white muzzle, white cheeks, white face markings, mask-like face, "
    "human, anthropomorphic, clothing"
)

if __name__ == "__main__":
    seeds = [int(x) for x in sys.argv[1:]] or [10]
    for s in seeds:
        gen(s, f"artifacts/gray-fox/gray_fox_sdxl_seed{s}_nomuzzle.png", PROMPT, NEGATIVE)
