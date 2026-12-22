#!/usr/bin/env python3
"""MIT-licensed stdio MCP adapter for sand3d 1.8.0 (Apache-2.0).

Runs inside the isolated `.nine-agent/venvs/sand3d` Python 3.13 venv (bpy 5.2.x),
keeping Steam Blender 5.3.1 untouched. Wraps sand3d's public Python API cleanly.
"""

from __future__ import annotations

import hashlib
import inspect
import json
import os
import subprocess
import sys
from pathlib import Path
from typing import Any

DEFAULT_SAND3D_PY = Path(
    os.environ.get(
        "NINE_SAND3D_PYTHON",
        str(Path(__file__).resolve().parent.parent / ".nine-agent" / "venvs" / "sand3d" / "Scripts" / "python.exe"),
    )
)
MAX_TIMEOUT_SECS = 180


def _sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def _resolve_output_dir(raw: str | None) -> Path:
    ws = Path(os.environ.get("NINE_WORKSPACE", str(Path(__file__).resolve().parent.parent))).resolve()
    target = Path(raw).resolve() if raw else (ws / ".nine-agent" / "artifacts" / "sand3d")
    if not str(target).lower().startswith(str(ws).lower()):
        raise ValueError(f"Output path outside workspace rejected: {target}")
    target.mkdir(parents=True, exist_ok=True)
    return target


def _run_in_venv(code: str, payload: dict[str, Any], timeout_secs: int = MAX_TIMEOUT_SECS) -> dict[str, Any]:
    if not DEFAULT_SAND3D_PY.is_file():
        return {"ok": False, "error": f"sand3d venv Python not found: {DEFAULT_SAND3D_PY}"}
    proc = subprocess.run(
        [str(DEFAULT_SAND3D_PY), "-c", code, json.dumps(payload)],
        capture_output=True,
        text=True,
        timeout=timeout_secs,
        check=False,
    )
    for line in reversed(proc.stdout.splitlines()):
        if line.startswith("S3D_RESULT:"):
            data = json.loads(line[len("S3D_RESULT:") :])
            if isinstance(data, dict) and data.get("glb_path") and Path(data["glb_path"]).is_file():
                data["glb_sha256"] = _sha256(Path(data["glb_path"]))
                data["glb_bytes"] = Path(data["glb_path"]).stat().st_size
            return data
    return {
        "ok": False,
        "error": f"sand3d exited {proc.returncode} without S3D_RESULT",
        "stderr_tail": proc.stderr[-1200:],
        "stdout_tail": proc.stdout[-600:],
    }


TOOLS = [
    {
        "name": "sand3d_status",
        "description": "Report installed sand3d version, source fingerprint, bundled bpy version, and public verb count.",
        "inputSchema": {"type": "object", "properties": {}},
    },
    {
        "name": "sand3d_api_lookup",
        "description": "Look up exact sand3d verb signatures and brief docstrings on demand (avoids dumping 11k tokens into context).",
        "inputSchema": {
            "type": "object",
            "properties": {"query": {"type": "string"}},
        },
    },
    {
        "name": "sand3d_run_program",
        "description": "Execute a sand3d Python script defining `build(s3d)` returning an object/assembly, export GLB/BLEND/STL/OBJ/USDA/URDF, and return mesh QA.",
        "inputSchema": {
            "type": "object",
            "required": ["code", "name"],
            "properties": {
                "name": {"type": "string"},
                "code": {"type": "string"},
                "output_dir": {"type": "string"},
                "formats": {"type": "array", "items": {"type": "string"}},
            },
        },
    },
    {
        "name": "sand3d_compile_semantic_shape",
        "description": "Generate parametric organic geometry (animal_tail, curved_vase, skull_muzzle, limb, branch_tree, smooth_blend) from a compact semantic spec in metres.",
        "inputSchema": {
            "type": "object",
            "required": ["semantic_spec"],
            "properties": {
                "semantic_spec": {"type": "object"},
                "output_dir": {"type": "string"},
            },
        },
    },
]


def _semantic_to_sand3d_code(spec: dict[str, Any]) -> str:
    """Convert unified semantic spec (metres) to concise sand3d (mm) program."""
    stype = str(spec.get("semantic_type") or "smooth_blend").strip().lower()
    if stype in ("animal_tail", "curved_taper", "sweep"):
        pts = [[float(c) * 1000.0 for c in p] for p in (spec.get("centerline") or [
            [0.0, 0.0, 0.0], [0.0, 0.16, 0.06], [0.0, 0.34, 0.02], [0.0, 0.50, -0.05]
        ])]
        xs = spec.get("cross_sections") or [
            {"position": 0.0, "radius": 0.045},
            {"position": 0.35, "radius": 0.075},
            {"position": 0.72, "radius": 0.058},
            {"position": 1.0, "radius": 0.014},
        ]
        # Pair positions to diameters for loft stations positioned along Y/Z
        n = len(pts)
        pos_r = sorted((float(x["position"]), float(x["radius"]) * 1000.0) for x in xs)
        diams = []
        for i in range(n):
            u = i / max(1, n - 1)
            r = pos_r[-1][1]
            for (p0, r0), (p1, r1) in zip(pos_r, pos_r[1:]):
                if p0 <= u <= p1:
                    t = (u - p0) / max(1e-6, p1 - p0)
                    r = r0 + (r1 - r0) * t
                    break
            diams.append(round(max(8.0, r * 2.0), 2))
        return f"""
def build(s3d):
    stations = []
    pts = {pts!r}
    diams = {diams!r}
    for p, d in zip(pts, diams):
        stations.append(s3d.station(p[1], d, d * 0.92, x=p[0], y=p[2]))
    tail = s3d.loft("tail", *stations, tip="round")
    s3d.smooth(tail)
    s3d.material(tail, "velvet", color="#c66931", roughness=0.88)
    return tail
"""
    if stype == "skull_muzzle":
        snout_mm = float(spec.get("snout_length", 0.11)) * 1000.0
        return f"""
def build(s3d):
    cranium = s3d.sphere("cranium", 148)
    cheek_l = s3d.at(s3d.sphere("cheek_l", 96), -48, -14, 18)
    cheek_r = s3d.at(s3d.sphere("cheek_r", 96), 48, -14, 18)
    muzzle = s3d.loft(
        "muzzle",
        s3d.station(0, 78, 66),
        s3d.station({snout_mm * 0.55:.1f}, 54, 46, y=-8),
        s3d.station({snout_mm:.1f}, 30, 26, y=-14),
        tip="round",
    )
    muzzle = s3d.at(s3d.transform(muzzle, rx=-90), 0, -24, 62)
    head = s3d.blend(cranium, cheek_l, cheek_r, muzzle, r=18)
    s3d.smooth(head)
    s3d.material(head, "velvet", color="#c66931", roughness=0.88)
    return head
"""
    if stype == "branch_tree":
        return """
def build(s3d):
    axes = s3d.branches(260, 56, levels=2, children=3, angle=38, seed=7, wander=8, droop=6)
    parts = [s3d.wire(a.name, a.path, a.d) for a in axes]
    root = s3d.join(parts[0], *parts[1:]) if len(parts) > 1 else parts[0]
    s3d.smooth(root)
    s3d.material(root, "walnut", roughness=0.85)
    return root
"""
    if stype == "limb":
        return """
def build(s3d):
    leg = s3d.loft(
        "limb",
        s3d.station(0, 36, 48, y=-16),
        s3d.station(110, 42, 44, y=18),
        s3d.station(230, 62, 64, y=-24),
        s3d.station(360, 88, 96, y=0),
        tip="round",
    )
    s3d.smooth(leg)
    s3d.material(leg, "velvet", color="#2c2420", roughness=0.90)
    return leg
"""
    if stype == "curved_vase":
        return f"""
def build(s3d):
    r_base = {float(spec.get("base_radius", 0.06)) * 1000.0:.1f}
    height = {float(spec.get("height", 0.28)) * 1000.0:.1f}
    vase = s3d.loft(
        "vase",
        s3d.station(0, r_base * 2.0, r_base * 2.0),
        s3d.station(height * 0.35, r_base * 2.9, r_base * 2.9),
        s3d.station(height * 0.72, r_base * 1.4, r_base * 1.4),
        s3d.station(height, r_base * 1.85, r_base * 1.85),
        tip="round",
    )
    s3d.smooth(vase)
    s3d.material(vase, "ceramic", color="#d8cfc0", roughness=0.35)
    return vase
"""
    # Default smooth_blend
    r_mm = float(spec.get("blend_radius", 0.045)) * 1000.0
    return f"""
def build(s3d):
    a = s3d.at(s3d.sphere("a", 440), -140, 0, 0)
    b = s3d.at(s3d.sphere("b", 380), 150, 0, 40)
    fused = s3d.blend(a, b, r={r_mm:.1f})
    s3d.smooth(fused)
    s3d.material(fused, "painted_metal", color="#c66931", roughness=0.55)
    return fused
"""


def handle_tool_call(name: str, args: dict[str, Any]) -> dict[str, Any]:
    if name == "sand3d_status":
        code = r"""
import json, bpy, sand3d as s3d
print("S3D_RESULT:" + json.dumps({
    "ok": True,
    "version": s3d.__version__,
    "fingerprint": s3d.fingerprint(),
    "bpy_version": bpy.app.version_string,
    "verb_count": len(s3d.__all__),
    "verbs": list(s3d.__all__),
    "license": "Apache-2.0",
}))
"""
        return _run_in_venv(code, {})
    if name == "sand3d_api_lookup":
        code = r"""
import inspect, json, sys, sand3d as s3d
q = (json.loads(sys.argv[1]).get("query") or "").strip().lower()
hits = []
for v in s3d.__all__:
    obj = getattr(s3d, v, None)
    if obj is None:
        continue
    doc = (inspect.getdoc(obj) or "").splitlines()
    first = doc[0] if doc else ""
    if not q or q in v.lower() or q in first.lower():
        try:
            sig = str(inspect.signature(obj))
        except Exception:
            sig = ""
        hits.append({"verb": v, "signature": sig, "doc": first})
print("S3D_RESULT:" + json.dumps({"ok": True, "count": len(hits), "matches": hits[:30]}))
"""
        return _run_in_venv(code, {"query": args.get("query", "")})
    if name == "sand3d_run_program":
        out_dir = _resolve_output_dir(args.get("output_dir"))
        raw_name = str(args.get("name") or "sand3d_part")
        stem = "".join(c if c.isalnum() or c in "-_" else "_" for c in raw_name)[:48] or "sand3d_part"
        formats = args.get("formats") or ["glb", "blend"]
        payload = {
            "name": stem,
            "code": str(args["code"]),
            "out_dir": str(out_dir),
            "formats": formats,
        }
        code = r"""
import json, os, sys, traceback, bpy, bmesh, sand3d as s3d
p = json.loads(sys.argv[1])
s3d.empty_scene()
ns = {"s3d": s3d, "bpy": bpy}
try:
    exec(p["code"], ns)
    build_fn = ns.get("build")
    if not callable(build_fn):
        raise RuntimeError("Script must define callable build(s3d)")
    root = build_fn(s3d)
    objs = [o for o in bpy.data.objects if o.type == "MESH"]
    verts = sum(len(o.data.vertices) for o in objs)
    faces = sum(len(o.data.polygons) for o in objs)
    nm = 0
    bd = 0
    for o in objs:
        bm = bmesh.new()
        bm.from_mesh(o.data)
        nm += sum(1 for e in bm.edges if not e.is_manifold)
        bd += sum(1 for e in bm.edges if e.is_boundary)
        bm.free()
    out = {
        "ok": True,
        "name": p["name"],
        "version": s3d.__version__,
        "fingerprint": s3d.fingerprint(),
        "mesh_objects": len(objs),
        "vertex_count": verts,
        "face_count": faces,
        "qa": {"non_manifold_edges": nm, "boundary_edges": bd},
        "exports": {},
    }
    out_dir = p["out_dir"]
    for fmt in p["formats"]:
        f = fmt.lower().lstrip(".")
        fp = os.path.join(out_dir, f"{p['name']}.{f}")
        if f == "blend":
            bpy.ops.wm.save_as_mainfile(filepath=fp)
            out["blend_path"] = fp
        else:
            s3d.export(root, fp)
            if f == "glb":
                out["glb_path"] = fp
        out["exports"][f] = fp
except Exception as exc:
    out = {"ok": False, "error": f"{type(exc).__name__}: {exc}", "traceback": traceback.format_exc()[-1500:]}
print("S3D_RESULT:" + json.dumps(out))
"""
        return _run_in_venv(code, payload)
    if name == "sand3d_compile_semantic_shape":
        spec = args["semantic_spec"]
        stem = str(spec.get("name") or f"s3d_{spec.get('semantic_type', 'shape')}")
        return handle_tool_call("sand3d_run_program", {
            "name": stem,
            "code": _semantic_to_sand3d_code(spec),
            "output_dir": args.get("output_dir"),
            "formats": ["glb", "blend"],
        })
    return {"ok": False, "error": f"Unknown tool: {name}"}


def _serve_stdio() -> None:
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except json.JSONDecodeError:
            continue
        rid = req.get("id")
        method = req.get("method", "")
        if method == "initialize":
            resp = {
                "jsonrpc": "2.0",
                "id": rid,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "nine-sand3d-mcp", "version": "1.0.0"},
                },
            }
        elif method == "notifications/initialized":
            continue
        elif method == "tools/list":
            resp = {"jsonrpc": "2.0", "id": rid, "result": {"tools": TOOLS}}
        elif method == "tools/call":
            params = req.get("params") or {}
            try:
                res = handle_tool_call(str(params.get("name", "")), params.get("arguments") or {})
                resp = {
                    "jsonrpc": "2.0",
                    "id": rid,
                    "result": {
                        "content": [{"type": "text", "text": json.dumps(res, ensure_ascii=False)}],
                        "isError": not bool(res.get("ok", True)),
                    },
                }
            except Exception as exc:
                resp = {
                    "jsonrpc": "2.0",
                    "id": rid,
                    "result": {
                        "content": [{"type": "text", "text": json.dumps({"ok": False, "error": str(exc)})}],
                        "isError": True,
                    },
                }
        elif rid is not None:
            resp = {"jsonrpc": "2.0", "id": rid, "error": {"code": -32601, "message": f"Method not found: {method}"}}
        else:
            continue
        sys.stdout.write(json.dumps(resp, ensure_ascii=False) + "\n")
        sys.stdout.flush()


if __name__ == "__main__":
    if len(sys.argv) >= 3 and sys.argv[1] == "--call":
        tname = sys.argv[2]
        targs = json.loads(sys.argv[3]) if len(sys.argv) >= 4 else {}
        print(json.dumps(handle_tool_call(tname, targs), ensure_ascii=False, indent=2))
    else:
        _serve_stdio()
