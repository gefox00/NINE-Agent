#!/usr/bin/env python3
"""Read-only RX-79[G] Ez-8 GLB QA. Never writes to the source GLB.

Pure-Python mode (default): header/JSON, counts, accessor bounds sanity,
index bounds, duplicate names, non-identity transforms, SHA-256 before/after.
Blender mode: run `blender --background --python scripts/ez8_readonly_qa.py --
--glb <path> --blender-mode` — imports into a temporary non-persistent session,
computes world-space bounds via bound_box x matrix_world, reports materials.
No .blend save, no export, no transform_apply, no material edits.
"""
import argparse, hashlib, json, math, struct, sys
from datetime import datetime, timezone
from pathlib import Path

DEFAULT_GLB = Path(".nine-agent/artifacts/blender_ez8_224140.glb")
EXPECTED_HEIGHT_M = 18.0

def sha256(p):
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""): h.update(chunk)
    return h.hexdigest()

def parse_glb(p):
    data = Path(p).read_bytes()
    if len(data) < 12 or data[:4] != b"glTF":
        return {"ok": False, "error": "bad magic / too short"}, None
    version, length = struct.unpack_from("<II", data, 4)
    if version != 2: return {"ok": False, "error": f"version {version} != 2"}, None
    if length != len(data): return {"ok": False, "error": "declared length != file size"}, None
    off, js = 12, None
    while off + 8 <= len(data):
        clen, ctype = struct.unpack_from("<II", data, off); off += 8
        if ctype == 0x4E4F534A:  # JSON
            js = json.loads(data[off:off+clen].decode("utf-8"))
        off += clen
    if js is None: return {"ok": False, "error": "no JSON chunk"}, None
    return {"ok": True, "version": version, "length": length}, js

def structural(js):
    r = {"meshes": len(js.get("meshes", [])), "nodes": len(js.get("nodes", [])),
         "materials": len(js.get("materials", [])), "accessors": len(js.get("accessors", [])),
         "issues": []}
    names = [n.get("name") for n in js.get("nodes", []) if n.get("name")]
    r["duplicate_node_names"] = sorted({n for n in names if names.count(n) > 1})
    if r["duplicate_node_names"]: r["issues"].append("duplicate node names")
    for i, a in enumerate(js.get("accessors", [])):
        for k in ("min", "max"):
            if k in a and any(not math.isfinite(v) for v in a[k]):
                r["issues"].append(f"accessor {i} {k} non-finite")
        if "bufferView" in a and a["bufferView"] >= len(js.get("bufferViews", [])):
            r["issues"].append(f"accessor {i} bufferView out of range")
    for i, m in enumerate(js.get("meshes", [])):
        for prim in m.get("primitives", []):
            if not prim.get("attributes"): r["issues"].append(f"mesh {i} empty primitive")
            if "indices" in prim and prim["indices"] >= len(js.get("accessors", [])):
                r["issues"].append(f"mesh {i} indices accessor out of range")
    r["non_identity_nodes"] = [n.get("name", f"#{i}") for i, n in enumerate(js.get("nodes", []))
                               if any(k in n for k in ("translation", "rotation", "scale"))]
    r["empty_meshes"] = [m.get("name", f"#{i}") for i, m in enumerate(js.get("meshes", []))
                         if not m.get("primitives")]
    return r

def blender_mode(glb, out):
    import bpy  # only available inside Blender
    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.ops.import_scene.gltf(filepath=str(glb))  # temp session only; never saved
    objs = [o for o in bpy.context.scene.objects if o.type == "MESH"]
    def world_bbox(o):
        pts = [o.matrix_world @ __import__("mathutils").Vector(c) for c in o.bound_box]
        return {"min": [min(p[i] for p in pts) for i in range(3)],
                "max": [max(p[i] for p in pts) for i in range(3)],
                "size": [max(p[i] for p in pts) - min(p[i] for p in pts) for i in range(3)]}
    parts = {o.name: world_bbox(o) for o in objs}
    allpts = [o.matrix_world @ __import__("mathutils").Vector(c) for o in objs for c in o.bound_box]
    overall = {"min": [min(p[i] for p in allpts) for i in range(3)],
               "max": [max(p[i] for p in allpts) for i in range(3)],
               "size": [max(p[i] for p in allpts) - min(p[i] for p in allpts) for i in range(3)]}
    mats = []
    for m in bpy.data.materials:
        diffuse = list(m.diffuse_color) if m else None
        base = None
        if m and m.use_nodes:
            for n in m.node_tree.nodes:
                if n.type == "BSDF_PRINCIPLED": base = list(n.inputs["Base Color"].default_value)
        mats.append({"name": m.name if m else None, "diffuse_color": diffuse,
                     "base_color": base,
                     "default_diffuse": diffuse == [0.8, 0.8, 0.8, 1.0]})
    return {"blender_version": bpy.app.version_string, "mesh_objects": len(objs),
            "overall_world_bbox": overall,
            "height_m": overall["size"][2],
            "height_within_5pct_of_18m": abs(overall["size"][2] - EXPECTED_HEIGHT_M) <= 0.05 * EXPECTED_HEIGHT_M,
            "parts_world_bbox": parts, "materials": mats,
            "note": "World-space via bound_box x matrix_world; raw accessor bounds NOT used."}

def main():
    ap = argparse.ArgumentParser(); ap.add_argument("--glb", type=Path, default=DEFAULT_GLB)
    ap.add_argument("--out", type=Path, default=None); ap.add_argument("--blender-mode", action="store_true")
    a = ap.parse_args()
    if not a.glb.is_file(): print(f"FAIL: GLB not found: {a.glb}", file=sys.stderr); return 2
    before = {"sha256": sha256(a.glb), "size": a.glb.stat().st_size}
    hdr, js = parse_glb(a.glb)
    report = {"glb": str(a.glb), "before": before, "header": hdr,
              "structural": structural(js) if js else None, "blender": None}
    if a.blender_mode:
        try: report["blender"] = blender_mode(a.glb, a.out)
        except Exception as e: report["blender"] = {"error": str(e)}
    report["after"] = {"sha256": sha256(a.glb), "size": a.glb.stat().st_size}
    report["hash_unchanged"] = before == report["after"]
    report["generated_at"] = datetime.now(timezone.utc).isoformat()
    out = a.out or Path("artifacts/ez8_qa") / datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ") / "report.json"
    out.parent.mkdir(parents=True, exist_ok=True); out.write_text(json.dumps(report, indent=2))
    print(json.dumps({"out": str(out), "hash_unchanged": report["hash_unchanged"],
                      "structural": report["structural"], "blender": report["blender"]}, indent=2))
    return 0 if report["hash_unchanged"] and hdr.get("ok") else 1

if __name__ == "__main__": raise SystemExit(main())
