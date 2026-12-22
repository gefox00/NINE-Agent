#!/usr/bin/env python3
"""SEPT-B005 Benchmark Harness: B005-A (Organic Basics) & B005-B (Clean Room Red Fox).

Compares four Clean Room approaches (ZERO existing 3D mesh reuse, NO fur hiding base defects):
  - Mode A (native):       Raw Blender bpy script (loft/ellipsoid/curves)
  - Mode B (agent_bridge): Out-of-tree Blender Agent Bridge Shape Program V1 (SDF uniform + adaptive_dual)
  - Mode C (sand3d):       Isolated sand3d 1.8.0 (Apache-2.0, bpy 5.2.6 LTS) parametric Python DSL
  - Mode D (hybrid):       BAB SDF head/torso/neck + sand3d lofted limbs/tail + Blender Native materials/assembly

Measures real wall-clock build time, code bytes / estimated LLM tokens, vertex/face/tri counts,
raw vs welded non-manifold & boundary edges, world-space dimensions, SHA-256, and renders 5-angle
Workbench PNGs identically via `scripts/render_glb_workbench.py`.
"""

from __future__ import annotations

import hashlib
import json
import os
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
BENCH_ROOT = ROOT / "benchmarks" / "SEPT-B005"
BLENDER_EXE = Path(r"C:\Program Files (x86)\Steam\steamapps\common\Blender\blender.exe")
SAND3D_PY = ROOT / ".nine-agent" / "venvs" / "sand3d" / "Scripts" / "python.exe"
BAB_ADDON = ROOT / ".nine-agent" / "backends" / "blender-agent-bridge" / "addon"
RENDER_SCRIPT = ROOT / "scripts" / "render_glb_workbench.py"

os.environ["NINE_WORKSPACE"] = str(ROOT)


def sha256(p: Path) -> str:
    h = hashlib.sha256()
    with p.open("rb") as f:
        for ch in iter(lambda: f.read(1 << 20), b""):
            h.update(ch)
    return h.hexdigest()


def est_tokens(text: str) -> int:
    # Conservative ~3.5 chars/token heuristic for structured code/JSON (explicitly estimated)
    return max(1, round(len(text) / 3.5))


def qa_and_render(glb_path: Path, render_dir: Path) -> dict[str, Any]:
    proc = subprocess.run(
        [
            str(BLENDER_EXE),
            "-b",
            "--factory-startup",
            "--disable-autoexec",
            "--python",
            str(RENDER_SCRIPT),
            "--",
            str(glb_path),
            str(render_dir),
        ],
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    for line in reversed(proc.stdout.splitlines()):
        if line.startswith("QA_RESULT:"):
            return json.loads(line[len("QA_RESULT:") :])
    return {"ok": False, "error": proc.stderr[-800:]}


def run_blender_native_code(code: str, out_blend: Path, out_glb: Path) -> dict[str, Any]:
    out_blend.parent.mkdir(parents=True, exist_ok=True)
    wrapper = f"""
import bpy, bmesh, json, sys, math
bpy.ops.wm.read_factory_settings(use_empty=True)
{code}
bpy.ops.wm.save_as_mainfile(filepath=r"{out_blend}")
bpy.ops.export_scene.gltf(filepath=r"{out_glb}", export_format="GLB")
objs = [o for o in bpy.data.objects if o.type == "MESH"]
print("NATIVE_RESULT:" + json.dumps({{"ok": True, "objects": len(objs), "verts": sum(len(o.data.vertices) for o in objs), "faces": sum(len(o.data.polygons) for o in objs)}}))
"""
    t0 = time.perf_counter()
    proc = subprocess.run(
        [str(BLENDER_EXE), "-b", "--factory-startup", "--disable-autoexec", "--python-expr", wrapper],
        capture_output=True,
        text=True,
        timeout=180,
        check=False,
    )
    wall_ms = round((time.perf_counter() - t0) * 1000)
    for line in reversed(proc.stdout.splitlines()):
        if line.startswith("NATIVE_RESULT:"):
            d = json.loads(line[len("NATIVE_RESULT:") :])
            d["wall_ms"] = wall_ms
            d["code_bytes"] = len(code.encode("utf-8"))
            d["est_tokens"] = est_tokens(code)
            d["glb_sha256"] = sha256(out_glb)
            return d
    return {"ok": False, "wall_ms": wall_ms, "error": proc.stderr[-800:]}


def run_bab_program(program: dict[str, Any], obj_name: str, out_dir: Path, meshing_mode: str = "uniform", resolution: int = 38) -> dict[str, Any]:
    out_dir.mkdir(parents=True, exist_ok=True)
    out_blend = out_dir / f"{obj_name}.blend"
    out_glb = out_dir / f"{obj_name}.glb"
    prog_text = json.dumps(program, indent=2)
    (out_dir / f"{obj_name}_program.json").write_text(prog_text, encoding="utf-8")
    runner = r"""
import json, sys, bpy
p = json.loads(sys.argv[-1])
sys.path.insert(0, p["addon"])
from claude_blender import shape_program_scene as sps
bpy.ops.wm.read_factory_settings(use_empty=True)
res = sps.compile_shape_program(
    bpy.context,
    program=p["program"],
    object_name=p["name"],
    meshing_mode=p["mode"],
    resolution=p["res"],
    smooth_iterations=2,
    adaptive_base_depth=4,
    adaptive_max_depth=6,
    color=tuple(p.get("color", [0.76, 0.40, 0.19, 1.0])),
)
if res.get("ok"):
    bpy.ops.wm.save_as_mainfile(filepath=p["blend"])
    obj = bpy.data.objects.get(res["object"])
    bpy.ops.object.select_all(action="DESELECT")
    obj.select_set(True)
    bpy.context.view_layer.objects.active = obj
    bpy.ops.export_scene.gltf(filepath=p["glb"], export_format="GLB", use_selection=True)
print("BAB_B005:" + json.dumps(res))
"""
    payload = {
        "addon": str(BAB_ADDON),
        "program": program,
        "name": obj_name,
        "mode": meshing_mode,
        "res": resolution,
        "blend": str(out_blend),
        "glb": str(out_glb),
    }
    t0 = time.perf_counter()
    proc = subprocess.run(
        [str(BLENDER_EXE), "-b", "--factory-startup", "--disable-autoexec", "--python-expr", runner, "--", json.dumps(payload)],
        capture_output=True,
        text=True,
        timeout=180,
        check=False,
    )
    wall_ms = round((time.perf_counter() - t0) * 1000)
    for line in reversed(proc.stdout.splitlines()):
        if line.startswith("BAB_B005:"):
            d = json.loads(line[len("BAB_B005:") :])
            d["wall_ms"] = wall_ms
            d["code_bytes"] = len(prog_text.encode("utf-8"))
            d["est_tokens"] = est_tokens(prog_text)
            if out_glb.is_file():
                d["glb_path"] = str(out_glb)
                d["glb_sha256"] = sha256(out_glb)
            return d
    return {"ok": False, "wall_ms": wall_ms, "error": proc.stderr[-800:]}


def run_sand3d_code(code: str, name: str, out_dir: Path) -> dict[str, Any]:
    out_dir.mkdir(parents=True, exist_ok=True)
    out_blend = out_dir / f"{name}.blend"
    out_glb = out_dir / f"{name}.glb"
    (out_dir / f"{name}.py").write_text(code, encoding="utf-8")
    runner = r"""
import json, sys, traceback, bpy, sand3d as s3d
p = json.loads(sys.argv[1])
s3d.empty_scene()
ns = {"s3d": s3d, "bpy": bpy}
try:
    exec(p["code"], ns)
    root = ns["build"](s3d)
    bpy.ops.wm.save_as_mainfile(filepath=p["blend"])
    s3d.export(root, p["glb"])
    out = {"ok": True, "version": s3d.__version__, "fingerprint": s3d.fingerprint()}
except Exception as e:
    out = {"ok": False, "error": f"{type(e).__name__}: {e}", "tb": traceback.format_exc()[-1000:]}
print("S3D_B005:" + json.dumps(out))
"""
    t0 = time.perf_counter()
    proc = subprocess.run(
        [str(SAND3D_PY), "-c", runner, json.dumps({"code": code, "blend": str(out_blend), "glb": str(out_glb)})],
        capture_output=True,
        text=True,
        timeout=180,
        check=False,
    )
    wall_ms = round((time.perf_counter() - t0) * 1000)
    for line in reversed(proc.stdout.splitlines()):
        if line.startswith("S3D_B005:"):
            d = json.loads(line[len("S3D_B005:") :])
            d["wall_ms"] = wall_ms
            d["code_bytes"] = len(code.encode("utf-8"))
            d["est_tokens"] = est_tokens(code)
            if out_glb.is_file():
                d["glb_path"] = str(out_glb)
                d["glb_sha256"] = sha256(out_glb)
            return d
    return {"ok": False, "wall_ms": wall_ms, "error": proc.stderr[-800:]}


# ---------- B005-A: 5 Organic Shape Basics ----------
NATIVE_B005A = {
    "smooth_blend": """
import mathutils
mat = bpy.data.materials.new("Orange"); mat.diffuse_color = (0.76, 0.40, 0.19, 1.0)
bpy.ops.mesh.primitive_uv_sphere_add(radius=0.22, location=(-0.14,0,0), segments=24, ring_count=16)
a = bpy.context.active_object; a.data.materials.append(mat)
bpy.ops.mesh.primitive_uv_sphere_add(radius=0.19, location=(0.15,0,0.04), segments=24, ring_count=16)
b = bpy.context.active_object
m = a.modifiers.new("Bool", "BOOLEAN"); m.operation = "UNION"; m.object = b
bpy.context.view_layer.objects.active = a; bpy.ops.object.modifier_apply(modifier=m.name)
bpy.data.objects.remove(b, do_unlink=True)
r = a.modifiers.new("Remesh", "REMESH"); r.mode = "VOXEL"; r.voxel_size = 0.015; r.use_smooth_shade = True
bpy.ops.object.modifier_apply(modifier=r.name)
""",
    "animal_tail": """
mat = bpy.data.materials.new("FoxOrange"); mat.diffuse_color = (0.76, 0.40, 0.19, 1.0)
cd = bpy.data.curves.new("TailCurve", "CURVE"); cd.dimensions = "3D"; cd.bevel_depth = 0.06; cd.bevel_resolution = 8
sp = cd.splines.new("NURBS"); pts = [(0,0,0,1),(0,0.16,0.06,1),(0,0.34,0.02,1),(0,0.50,-0.05,1)]
sp.points.add(len(pts)-1)
radii = [0.75, 1.25, 0.98, 0.25]
for i,(pt,rad) in enumerate(zip(pts,radii)):
    sp.points[i].co = pt; sp.points[i].radius = rad
sp.use_endpoint_u = True
ob = bpy.data.objects.new("Tail", cd); bpy.context.collection.objects.link(ob)
ob.data.materials.append(mat); bpy.context.view_layer.objects.active = ob; ob.select_set(True)
bpy.ops.object.convert(target="MESH")
""",
    "skull_muzzle": """
mat = bpy.data.materials.new("FoxOrange"); mat.diffuse_color = (0.76, 0.40, 0.19, 1.0)
bpy.ops.mesh.primitive_uv_sphere_add(radius=0.075, location=(0,0,0)); head = bpy.context.active_object
head.scale = (0.96, 1.05, 0.88); bpy.ops.object.transform_apply(scale=True)
bpy.ops.mesh.primitive_cone_add(vertices=20, radius1=0.044, radius2=0.015, depth=0.11, location=(0,-0.095,-0.016), rotation=(1.5708,0,0))
mz = bpy.context.active_object
for s in (-1, 1):
    bpy.ops.mesh.primitive_uv_sphere_add(radius=0.048, location=(s*0.048,-0.015,-0.015))
    c = bpy.context.active_object; m = head.modifiers.new("U", "BOOLEAN"); m.operation="UNION"; m.object=c
    bpy.context.view_layer.objects.active = head; bpy.ops.object.modifier_apply(modifier=m.name); bpy.data.objects.remove(c, do_unlink=True)
m = head.modifiers.new("U2", "BOOLEAN"); m.operation="UNION"; m.object=mz
bpy.context.view_layer.objects.active = head; bpy.ops.object.modifier_apply(modifier=m.name); bpy.data.objects.remove(mz, do_unlink=True)
r = head.modifiers.new("Rem", "REMESH"); r.mode="VOXEL"; r.voxel_size=0.006; r.use_smooth_shade=True
bpy.ops.object.modifier_apply(modifier=r.name); head.data.materials.append(mat)
""",
    "limb": """
mat = bpy.data.materials.new("DarkLeg"); mat.diffuse_color = (0.14, 0.11, 0.10, 1.0)
cd = bpy.data.curves.new("Limb", "CURVE"); cd.dimensions="3D"; cd.bevel_depth=0.032; cd.bevel_resolution=6
sp = cd.splines.new("POLY"); pts=[(0,0,0.36,1),(0,-0.035,0.23,1),(0,0.028,0.12,1),(0,-0.015,0.02,1)]
sp.points.add(len(pts)-1)
for i,(pt,rad) in enumerate(zip(pts,[1.4,0.92,0.70,0.58])):
    sp.points[i].co=pt; sp.points[i].radius=rad
ob=bpy.data.objects.new("Limb",cd); bpy.context.collection.objects.link(ob); ob.data.materials.append(mat)
bpy.context.view_layer.objects.active=ob; ob.select_set(True); bpy.ops.object.convert(target="MESH")
""",
    "torso_neck": """
mat = bpy.data.materials.new("FoxOrange"); mat.diffuse_color = (0.76, 0.40, 0.19, 1.0)
bpy.ops.mesh.primitive_uv_sphere_add(radius=0.11, location=(0,-0.10,0)); chest=bpy.context.active_object
chest.scale=(0.88,1.32,0.95); bpy.ops.object.transform_apply(scale=True)
bpy.ops.mesh.primitive_uv_sphere_add(radius=0.10, location=(0,0.15,0.01)); hip=bpy.context.active_object
hip.scale=(0.88,1.30,0.92); bpy.ops.object.transform_apply(scale=True)
bpy.ops.mesh.primitive_cylinder_add(radius=0.056, depth=0.22, location=(0,-0.23,0.10), rotation=(-0.78,0,0)); neck=bpy.context.active_object
for part in (hip, neck):
    m=chest.modifiers.new("U","BOOLEAN"); m.operation="UNION"; m.object=part
    bpy.context.view_layer.objects.active=chest; bpy.ops.object.modifier_apply(modifier=m.name); bpy.data.objects.remove(part,do_unlink=True)
r=chest.modifiers.new("Rem","REMESH"); r.mode="VOXEL"; r.voxel_size=0.01; r.use_smooth_shade=True
bpy.ops.object.modifier_apply(modifier=r.name); chest.data.materials.append(mat)
""",
}

SAND3D_B005A = {
    "smooth_blend": """
def build(s3d):
    a = s3d.at(s3d.sphere("a", 440), -140, 0, 0)
    b = s3d.at(s3d.sphere("b", 380), 150, 0, 40)
    f = s3d.blend(a, b, r=55)
    s3d.smooth(f); s3d.material(f, "painted_metal", color="#c66931", roughness=0.55)
    return f
""",
    "animal_tail": """
def build(s3d):
    t = s3d.loft("tail",
        s3d.station(0, 90, 84, y=0),
        s3d.station(160, 150, 138, y=60),
        s3d.station(340, 120, 110, y=20),
        s3d.station(500, 28, 28, y=-50), tip="round")
    s3d.smooth(t); s3d.material(t, "velvet", color="#c66931", roughness=0.88)
    return t
""",
    "skull_muzzle": """
def build(s3d):
    c = s3d.sphere("cranium", 148)
    cl = s3d.at(s3d.sphere("cl", 96), -48, -14, 18)
    cr = s3d.at(s3d.sphere("cr", 96), 48, -14, 18)
    mz = s3d.loft("mz", s3d.station(0, 78, 66), s3d.station(60, 54, 46, y=-8), s3d.station(112, 28, 24, y=-14), tip="round")
    mz = s3d.at(s3d.transform(mz, rx=-90), 0, -24, 62)
    h = s3d.blend(c, cl, cr, mz, r=18)
    s3d.smooth(h); s3d.material(h, "velvet", color="#c66931", roughness=0.88)
    return h
""",
    "limb": """
def build(s3d):
    l = s3d.loft("limb",
        s3d.station(0, 36, 48, y=-16),
        s3d.station(110, 42, 44, y=18),
        s3d.station(230, 62, 64, y=-24),
        s3d.station(360, 88, 96, y=0), tip="round")
    s3d.smooth(l); s3d.material(l, "velvet", color="#241c18", roughness=0.90)
    return l
""",
    "torso_neck": """
def build(s3d):
    ch = s3d.at(s3d.sphere("chest", 220), 0, -100, 0, scale=(0.88, 1.32, 0.95))
    hi = s3d.at(s3d.sphere("hip", 200), 0, 150, 10, scale=(0.88, 1.30, 0.92))
    nk = s3d.loft("neck", s3d.station(0, 130, 120), s3d.station(110, 108, 102, y=-50), s3d.station(200, 92, 88, y=-95), tip="round")
    nk = s3d.at(s3d.transform(nk, rx=-35), 0, -170, 80)
    b = s3d.blend(ch, hi, nk, r=32)
    s3d.smooth(b); s3d.material(b, "velvet", color="#c66931", roughness=0.88)
    return b
""",
}

# ---------- B005-B: Clean Room Winter Red Fox Base Mesh (NO FUR!) ----------
# Mode B: Single continuous BAB SDF Shape Program (cranium, cheeks, nasal bridge, muzzle, ears, neck, ribcage, lumbar, 4 articulated legs + paws, bushy tail)
FOX_BAB_PROGRAM = {
    "schema_version": 1,
    "name": "CleanRoomRedFox_BAB",
    "bounds": {"min": [-0.26, -0.58, -0.04], "max": [0.26, 0.92, 0.62]},
    "nodes": [
        {"id": "ribcage", "type": "ellipsoid", "op": "union", "semantic_role": "ribcage", "radii": [0.095, 0.145, 0.105], "transform": {"location": [0.0, -0.10, 0.34]}},
        {"id": "lumbar", "type": "ellipsoid", "op": "union", "semantic_role": "lumbar", "radii": [0.088, 0.145, 0.094], "blend": 0.075, "transform": {"location": [0.0, 0.16, 0.35]}},
        {"id": "neck", "type": "sweep", "op": "union", "semantic_role": "neck", "points": [[0.0, -0.16, 0.37], [0.0, -0.26, 0.44], [0.0, -0.32, 0.49]], "radii": [0.074, 0.056, 0.048], "blend": 0.060},
        {"id": "cranium", "type": "ellipsoid", "op": "union", "semantic_role": "cranium", "radii": [0.068, 0.076, 0.060], "blend": 0.032, "transform": {"location": [0.0, -0.34, 0.50]}},
        {"id": "cheek_l", "type": "ellipsoid", "op": "union", "semantic_role": "cheek", "radii": [0.044, 0.048, 0.038], "blend": 0.028, "transform": {"location": [-0.044, -0.36, 0.485]}},
        {"id": "cheek_r", "type": "ellipsoid", "op": "union", "semantic_role": "cheek", "radii": [0.044, 0.048, 0.038], "blend": 0.028, "transform": {"location": [0.044, -0.36, 0.485]}},
        {"id": "muzzle", "type": "sweep", "op": "union", "semantic_role": "muzzle", "points": [[0.0, -0.38, 0.49], [0.0, -0.45, 0.478], [0.0, -0.505, 0.472]], "radii": [0.040, 0.026, 0.014], "blend": 0.034},
        {"id": "ear_l", "type": "sweep", "op": "union", "semantic_role": "ear", "points": [[-0.042, -0.315, 0.535], [-0.058, -0.312, 0.578], [-0.066, -0.308, 0.608]], "radii": [0.026, 0.019, 0.008], "blend": 0.016},
        {"id": "ear_r", "type": "sweep", "op": "union", "semantic_role": "ear", "points": [[0.042, -0.315, 0.535], [0.058, -0.312, 0.578], [0.066, -0.308, 0.608]], "radii": [0.026, 0.019, 0.008], "blend": 0.016},
        {"id": "fl_leg", "type": "sweep", "op": "union", "semantic_role": "leg_fl", "points": [[-0.068, -0.15, 0.30], [-0.068, -0.18, 0.20], [-0.068, -0.14, 0.10], [-0.068, -0.16, 0.018]], "radii": [0.042, 0.026, 0.020, 0.017], "blend": 0.032},
        {"id": "fr_leg", "type": "sweep", "op": "union", "semantic_role": "leg_fr", "points": [[0.068, -0.15, 0.30], [0.068, -0.18, 0.20], [0.068, -0.14, 0.10], [0.068, -0.16, 0.018]], "radii": [0.042, 0.026, 0.020, 0.017], "blend": 0.032},
        {"id": "hl_leg", "type": "sweep", "op": "union", "semantic_role": "leg_hl", "points": [[-0.072, 0.19, 0.31], [-0.074, 0.15, 0.21], [-0.072, 0.25, 0.12], [-0.072, 0.21, 0.018]], "radii": [0.052, 0.032, 0.021, 0.017], "blend": 0.036},
        {"id": "hr_leg", "type": "sweep", "op": "union", "semantic_role": "leg_hr", "points": [[0.072, 0.19, 0.31], [0.074, 0.15, 0.21], [0.072, 0.25, 0.12], [0.072, 0.21, 0.018]], "radii": [0.052, 0.032, 0.021, 0.017], "blend": 0.036},
        {"id": "paw_fl", "type": "ellipsoid", "op": "union", "semantic_role": "paw", "radii": [0.021, 0.031, 0.014], "blend": 0.014, "transform": {"location": [-0.068, -0.175, 0.014]}},
        {"id": "paw_fr", "type": "ellipsoid", "op": "union", "semantic_role": "paw", "radii": [0.021, 0.031, 0.014], "blend": 0.014, "transform": {"location": [0.068, -0.175, 0.014]}},
        {"id": "paw_hl", "type": "ellipsoid", "op": "union", "semantic_role": "paw", "radii": [0.021, 0.031, 0.014], "blend": 0.014, "transform": {"location": [-0.072, 0.195, 0.014]}},
        {"id": "paw_hr", "type": "ellipsoid", "op": "union", "semantic_role": "paw", "radii": [0.021, 0.031, 0.014], "blend": 0.014, "transform": {"location": [0.072, 0.195, 0.014]}},
        {"id": "tail", "type": "sweep", "op": "union", "semantic_role": "tail", "points": [[0.0, 0.25, 0.35], [0.0, 0.35, 0.37], [0.0, 0.46, 0.375], [0.0, 0.58, 0.35], [0.0, 0.70, 0.305], [0.0, 0.82, 0.245]], "radii": [0.044, 0.066, 0.080, 0.074, 0.048, 0.016], "blend": 0.045},
    ],
}

# Mode C: sand3d declarative parametric fox base mesh (all lengths in mm -> exported in m!)
FOX_SAND3D_CODE = """
def build(s3d):
    chest = s3d.at(s3d.sphere("chest", 206), 0, -100, 240, scale=(0.90, 1.38, 0.96))
    lumbar = s3d.at(s3d.sphere("lumbar", 190), 0, 155, 258, scale=(0.88, 1.42, 0.92))
    neck_path = s3d.spline([(0, -155, 365), (0, -235, 425), (0, -305, 482)])
    neck = s3d.sweep("neck", s3d.circle(134), neck_path, scale=0.68)
    cranium = s3d.at(s3d.sphere("cranium", 138), 0, -335, 442, scale=(0.96, 1.08, 0.86))
    cl = s3d.at(s3d.sphere("cheek_l", 90), -44, -352, 445)
    cr = s3d.at(s3d.sphere("cheek_r", 90), 44, -352, 445)
    mz_path = s3d.spline([(0, -365, 492), (0, -435, 480), (0, -505, 472)])
    mz = s3d.sweep("muzzle", s3d.circle(78), mz_path, scale=0.34)
    tail_path = s3d.spline([(0, 255, 352), (0, 385, 378), (0, 540, 365), (0, 690, 315), (0, 825, 250)])
    tail = s3d.sweep("tail", s3d.circle(110), tail_path, scale=0.32)
    el = s3d.sweep("ear_l", s3d.ellipse(48, 34), s3d.spline([(-42, -315, 530), (-58, -312, 578), (-66, -308, 612)]), scale=0.30)
    er = s3d.sweep("ear_r", s3d.ellipse(48, 34), s3d.spline([(42, -315, 530), (58, -312, 578), (66, -308, 612)]), scale=0.30)
    body = s3d.blend(chest, lumbar, neck, cranium, cl, cr, mz, tail, el, er, r=24)

    def make_leg(name, x, y_pts, z_pts, d_top):
        p = s3d.spline([(x, y, z) for y, z in zip(y_pts, z_pts)])
        return s3d.sweep(name, s3d.circle(d_top), p, scale=0.40)

    legs = [
        make_leg("fl", -68, [-150, -180, -140, -162], [305, 200, 100, 18], 78),
        make_leg("fr",  68, [-150, -180, -140, -162], [305, 200, 100, 18], 78),
        make_leg("hl", -72, [190, 150, 248, 210], [315, 210, 120, 18], 96),
        make_leg("hr",  72, [190, 150, 248, 210], [315, 210, 120, 18], 96),
    ]
    paws = [
        s3d.at(s3d.sphere("pfl", 42), -68, -172, 0, scale=(1.0, 1.4, 0.65)),
        s3d.at(s3d.sphere("pfr", 42),  68, -172, 0, scale=(1.0, 1.4, 0.65)),
        s3d.at(s3d.sphere("phl", 42), -72,  198, 0, scale=(1.0, 1.4, 0.65)),
        s3d.at(s3d.sphere("phr", 42),  72,  198, 0, scale=(1.0, 1.4, 0.65)),
    ]
    fox = s3d.blend(body, *legs, *paws, r=14)
    s3d.smooth(fox)
    s3d.material(fox, "velvet", color="#c66931", roughness=0.88)
    return fox
"""

# Mode A: Blender Native primitive + boolean + voxel remesh baseline
FOX_NATIVE_CODE = """
mat = bpy.data.materials.new("FoxOrange"); mat.diffuse_color = (0.76, 0.40, 0.19, 1.0)
def add_sph(loc, scl, rad=1.0):
    bpy.ops.mesh.primitive_uv_sphere_add(radius=rad, location=loc, segments=20, ring_count=14)
    o = bpy.context.active_object; o.scale = scl; bpy.ops.object.transform_apply(scale=True); return o
base = add_sph((0,-0.10,0.34),(0.095,0.145,0.105))
parts = [
    add_sph((0,0.16,0.35),(0.088,0.145,0.094)),
    add_sph((0,-0.34,0.50),(0.068,0.076,0.060)),
    add_sph((-0.044,-0.36,0.485),(0.044,0.048,0.038)),
    add_sph((0.044,-0.36,0.485),(0.044,0.048,0.038)),
]
bpy.ops.mesh.primitive_cone_add(vertices=18, radius1=0.042, radius2=0.014, depth=0.13, location=(0,-0.44,0.48), rotation=(1.5708,0,0)); parts.append(bpy.context.active_object)
bpy.ops.mesh.primitive_cylinder_add(radius=0.052, depth=0.22, location=(0,-0.24,0.42), rotation=(-0.78,0,0)); parts.append(bpy.context.active_object)
for s in (-1,1):
    bpy.ops.mesh.primitive_cone_add(vertices=12, radius1=0.025, radius2=0.006, depth=0.08, location=(s*0.048,-0.31,0.57)); parts.append(bpy.context.active_object)
    bpy.ops.mesh.primitive_cylinder_add(radius=0.024, depth=0.32, location=(s*0.068,-0.16,0.16)); parts.append(bpy.context.active_object)
    bpy.ops.mesh.primitive_cylinder_add(radius=0.026, depth=0.33, location=(s*0.072,0.19,0.165)); parts.append(bpy.context.active_object)
    parts.append(add_sph((s*0.068,-0.18,0.014),(0.021,0.031,0.014)))
    parts.append(add_sph((s*0.072,0.18,0.014),(0.021,0.031,0.014)))
for i,(y,z,r) in enumerate([(0.30,0.35,0.045),(0.45,0.38,0.075),(0.62,0.33,0.065),(0.78,0.26,0.022)]):
    parts.append(add_sph((0,y,z),(r,r*1.1,r)))
for p in parts:
    m = base.modifiers.new("U","BOOLEAN"); m.operation="UNION"; m.object=p
    bpy.context.view_layer.objects.active=base; bpy.ops.object.modifier_apply(modifier=m.name)
    bpy.data.objects.remove(p, do_unlink=True)
r = base.modifiers.new("Rem","REMESH"); r.mode="VOXEL"; r.voxel_size=0.012; r.use_smooth_shade=True
bpy.ops.object.modifier_apply(modifier=r.name); base.data.materials.append(mat)
"""


def main() -> int:
    results: dict[str, Any] = {"b005a": {}, "b005b": {}}

    # ---- B005-A ----
    print("[B005-A] Running 5 organic basics x 3 backends...")
    for shape in ("smooth_blend", "animal_tail", "skull_muzzle", "limb", "torso_neck"):
        results["b005a"][shape] = {}
        # 1. Native
        n_dir = BENCH_ROOT / "native" / "b005a"
        n_res = run_blender_native_code(NATIVE_B005A[shape], n_dir / f"{shape}.blend", n_dir / f"{shape}.glb")
        n_qa = qa_and_render(n_dir / f"{shape}.glb", BENCH_ROOT / "renders" / f"b005a_native_{shape}") if n_res.get("ok") else {}
        results["b005a"][shape]["native"] = {**n_res, "qa": n_qa}
        # 2. BAB
        sys.path.insert(0, str(ROOT / "scripts"))
        import bab_shape_mcp
        prog = bab_shape_mcp.semantic_to_shape_program({"name": shape, "semantic_type": shape})
        b_res = run_bab_program(prog, shape, BENCH_ROOT / "agent_bridge" / "b005a", resolution=34)
        b_qa = qa_and_render(Path(b_res["glb_path"]), BENCH_ROOT / "renders" / f"b005a_bab_{shape}") if b_res.get("ok") else {}
        results["b005a"][shape]["agent_bridge"] = {**b_res, "qa": b_qa}
        # 3. sand3d
        s_res = run_sand3d_code(SAND3D_B005A[shape], shape, BENCH_ROOT / "sand3d" / "b005a")
        s_qa = qa_and_render(Path(s_res["glb_path"]), BENCH_ROOT / "renders" / f"b005a_sand3d_{shape}") if s_res.get("ok") else {}
        results["b005a"][shape]["sand3d"] = {**s_res, "qa": s_qa}
        print(f"  {shape}: native={n_res.get('ok')} bab={b_res.get('ok')} sand3d={s_res.get('ok')}")

    # ---- B005-B: Clean Room Red Fox (Modes A, B, B-adaptive, C, D-hybrid) ----
    print("[B005-B] Running Clean Room Winter Red Fox base-mesh comparison...")
    # Mode A: Native
    na_res = run_blender_native_code(FOX_NATIVE_CODE, BENCH_ROOT / "native" / "fox_native.blend", BENCH_ROOT / "native" / "fox_native.glb")
    na_qa = qa_and_render(BENCH_ROOT / "native" / "fox_native.glb", BENCH_ROOT / "renders" / "b005b_modeA_native") if na_res.get("ok") else {}
    results["b005b"]["mode_a_native"] = {**na_res, "qa": na_qa}

    # Mode B: BAB uniform + adaptive_dual
    bb_res = run_bab_program(FOX_BAB_PROGRAM, "fox_bab_uniform", BENCH_ROOT / "agent_bridge", meshing_mode="uniform", resolution=56)
    bb_qa = qa_and_render(Path(bb_res["glb_path"]), BENCH_ROOT / "renders" / "b005b_modeB_bab_uniform") if bb_res.get("ok") else {}
    results["b005b"]["mode_b_bab_uniform"] = {**bb_res, "qa": bb_qa}

    ba_res = run_bab_program(FOX_BAB_PROGRAM, "fox_bab_adaptive", BENCH_ROOT / "agent_bridge", meshing_mode="adaptive_dual")
    ba_qa = qa_and_render(Path(ba_res["glb_path"]), BENCH_ROOT / "renders" / "b005b_modeB_bab_adaptive") if ba_res.get("ok") else {}
    results["b005b"]["mode_b_bab_adaptive"] = {**ba_res, "qa": ba_qa}

    # Mode C: sand3d
    sc_res = run_sand3d_code(FOX_SAND3D_CODE, "fox_sand3d", BENCH_ROOT / "sand3d")
    sc_qa = qa_and_render(Path(sc_res["glb_path"]), BENCH_ROOT / "renders" / "b005b_modeC_sand3d") if sc_res.get("ok") else {}
    results["b005b"]["mode_c_sand3d"] = {**sc_res, "qa": sc_qa}

    # Mode D: Hybrid (BAB SDF core body+head+legs + sand3d parametric bushy tail + Blender Native multi-material polish)
    hybrid_core_prog = {
        "schema_version": 1,
        "name": "fox_hybrid_core",
        "bounds": {"min": [-0.20, -0.58, -0.04], "max": [0.20, 0.38, 0.64]},
        "nodes": [n for n in FOX_BAB_PROGRAM["nodes"] if n["id"] != "tail"],
    }
    hy_core = run_bab_program(hybrid_core_prog, "fox_hybrid_core", BENCH_ROOT / "hybrid", meshing_mode="uniform", resolution=56)
    hy_tail_code = """
def build(s3d):
    tail_path = s3d.spline([(0, 245, 348), (0, 380, 378), (0, 535, 368), (0, 690, 315), (0, 825, 248)])
    tail = s3d.sweep("hybrid_tail", s3d.circle(130), tail_path, scale=0.28)
    s3d.smooth(tail)
    s3d.material(tail, "velvet", color="#c66931", roughness=0.88)
    return tail
"""
    hy_tail = run_sand3d_code(hy_tail_code, "fox_hybrid_tail", BENCH_ROOT / "hybrid")
    if hy_core.get("ok") and hy_tail.get("ok"):
        assemble_code = f"""
bpy.ops.import_scene.gltf(filepath=r"{hy_core['glb_path']}")
core_objs = [o for o in bpy.data.objects if o.type == "MESH"]
bpy.ops.import_scene.gltf(filepath=r"{hy_tail['glb_path']}")
tail_objs = [o for o in bpy.data.objects if o.type == "MESH" and o not in core_objs]
# Apply distinct anatomical color-blocking polish in Blender Native (including Principled BSDF Base Color!)
def mk_mat(name, rgba):
    m = bpy.data.materials.new(name)
    m.diffuse_color = rgba
    m.use_nodes = True
    for n in m.node_tree.nodes:
        if n.type == "BSDF_PRINCIPLED":
            n.inputs["Base Color"].default_value = rgba
            n.inputs["Roughness"].default_value = 0.85
    return m
mat_fur = mk_mat("RedFoxCoat", (0.74, 0.31, 0.11, 1.0))
mat_tip = mk_mat("TailTipWhite", (0.94, 0.91, 0.87, 1.0))
for o in core_objs:
    o.data.materials.clear(); o.data.materials.append(mat_fur)
for o in tail_objs:
    o.data.materials.clear(); o.data.materials.append(mat_fur)
    o.data.materials.append(mat_tip)
    for poly in o.data.polygons:
        if poly.center.y > 0.72:
            poly.material_index = 1
"""
        hy_asm = run_blender_native_code(assemble_code, BENCH_ROOT / "hybrid" / "fox_hybrid.blend", BENCH_ROOT / "hybrid" / "fox_hybrid.glb")
        hy_asm["wall_ms_total"] = hy_core["wall_ms"] + hy_tail["wall_ms"] + hy_asm["wall_ms"]
        hy_asm["code_bytes_total"] = hy_core["code_bytes"] + hy_tail["code_bytes"] + hy_asm["code_bytes"]
        hy_asm["est_tokens_total"] = hy_core["est_tokens"] + hy_tail["est_tokens"] + hy_asm["est_tokens"]
        hy_qa = qa_and_render(BENCH_ROOT / "hybrid" / "fox_hybrid.glb", BENCH_ROOT / "renders" / "b005b_modeD_hybrid") if hy_asm.get("ok") else {}
        results["b005b"]["mode_d_hybrid"] = {**hy_asm, "core": hy_core, "tail": hy_tail, "qa": hy_qa}
    else:
        results["b005b"]["mode_d_hybrid"] = {"ok": False, "core": hy_core, "tail": hy_tail}

    out_json = BENCH_ROOT / "comparison.json"
    out_json.parent.mkdir(parents=True, exist_ok=True)
    out_json.write_text(json.dumps(results, indent=2), encoding="utf-8")
    print(f"\nSaved {out_json}")
    for mode, d in results["b005b"].items():
        qa = d.get("qa") or {}
        w = qa.get("welded") or {}
        print(f"  {mode}: ok={d.get('ok')} ms={d.get('wall_ms_total', d.get('wall_ms'))} est_tok={d.get('est_tokens_total', d.get('est_tokens'))} tris={w.get('tris')} welded_nm={w.get('non_manifold')} welded_bd={w.get('boundary')} size={qa.get('world_size_m')} err={d.get('error') or d.get('message')}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
