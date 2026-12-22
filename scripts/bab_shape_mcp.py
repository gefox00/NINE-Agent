#!/usr/bin/env python3
"""MIT-licensed headless stdio MCP adapter for out-of-tree Blender Agent Bridge.

Invokes the separately installed GPL-3.0-or-later `claude_blender.shape_program*`
API inside isolated `blender -b --factory-startup --disable-autoexec` subprocesses.
Contains zero copied GPL-3.0 source code.
"""

from __future__ import annotations

import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path
from typing import Any

DEFAULT_BLENDER = Path(
    os.environ.get(
        "NINE_BLENDER_EXE",
        r"C:\Program Files (x86)\Steam\steamapps\common\Blender\blender.exe",
    )
)
DEFAULT_BAB_ROOT = Path(
    os.environ.get(
        "NINE_BAB_ROOT",
        str(Path(__file__).resolve().parent.parent / ".nine-agent" / "backends" / "blender-agent-bridge"),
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
    target = Path(raw).resolve() if raw else (ws / ".nine-agent" / "artifacts" / "bab")
    if not str(target).lower().startswith(str(ws).lower()):
        raise ValueError(f"Output path outside workspace rejected: {target}")
    target.mkdir(parents=True, exist_ok=True)
    return target


def semantic_to_shape_program(spec: dict[str, Any]) -> dict[str, Any]:
    """Convert unified high-level semantic shape spec into Shape Program V1 dict."""
    stype = str(spec.get("semantic_type") or "smooth_blend").strip().lower()
    name = str(spec.get("name") or f"semantic_{stype}")
    blend = float(spec.get("blend", 0.08))
    nodes: list[dict[str, Any]] = []

    if stype in ("animal_tail", "curved_taper", "sweep"):
        pts = spec.get("centerline") or [
            [0.0, 0.0, 0.0],
            [0.0, 0.15, 0.06],
            [0.0, 0.34, 0.02],
            [0.0, 0.50, -0.05],
        ]
        xs = spec.get("cross_sections") or [
            {"position": 0.0, "radius": 0.045},
            {"position": 0.35, "radius": 0.075},
            {"position": 0.72, "radius": 0.060},
            {"position": 1.0, "radius": 0.014},
        ]
        radii = [float(x["radius"]) for x in xs]
        if len(radii) != len(pts):
            # Linearly interpolate radii onto centerline point count
            n = len(pts)
            pos_r = sorted((float(x["position"]), float(x["radius"])) for x in xs)
            radii = []
            for i in range(n):
                u = i / max(1, n - 1)
                r = pos_r[-1][1]
                for (p0, r0), (p1, r1) in zip(pos_r, pos_r[1:]):
                    if p0 <= u <= p1:
                        t = (u - p0) / max(1e-6, p1 - p0)
                        r = r0 + (r1 - r0) * t
                        break
                radii.append(max(0.005, round(r, 5)))
        nodes.append({
            "id": "tail_core",
            "type": "sweep",
            "op": "union",
            "semantic_role": "tail",
            "points": [[float(c) for c in p] for p in pts],
            "radii": radii,
        })
    elif stype == "skull_muzzle":
        head_r = spec.get("head_radii") or [0.072, 0.078, 0.066]
        snout_len = float(spec.get("snout_length", 0.11))
        nodes = [
            {
                "id": "cranium",
                "type": "ellipsoid",
                "op": "union",
                "semantic_role": "cranium",
                "radii": [float(v) for v in head_r],
            },
            {
                "id": "cheek_l",
                "type": "ellipsoid",
                "op": "union",
                "semantic_role": "cheek_left",
                "radii": [0.048, 0.052, 0.042],
                "blend": 0.035,
                "transform": {"location": [-0.048, -0.015, -0.015]},
            },
            {
                "id": "cheek_r",
                "type": "ellipsoid",
                "op": "union",
                "semantic_role": "cheek_right",
                "radii": [0.048, 0.052, 0.042],
                "blend": 0.035,
                "transform": {"location": [0.048, -0.015, -0.015]},
            },
            {
                "id": "muzzle",
                "type": "sweep",
                "op": "union",
                "semantic_role": "muzzle",
                "points": [
                    [0.0, -0.035, -0.008],
                    [0.0, -0.035 - snout_len * 0.55, -0.015],
                    [0.0, -0.035 - snout_len, -0.020],
                ],
                "radii": [0.046, 0.030, 0.016],
                "blend": 0.042,
            },
            {
                "id": "forehead_bridge",
                "type": "capsule",
                "op": "union",
                "semantic_role": "nasal_bridge",
                "point_a": [0.0, -0.02, 0.036],
                "point_b": [0.0, -0.035 - snout_len * 0.85, -0.010],
                "radius": 0.022,
                "blend": 0.030,
            },
        ]
    elif stype == "limb":
        pts = spec.get("joints") or [
            [0.0, 0.0, 0.36],
            [0.0, -0.04, 0.23],
            [0.0, 0.03, 0.12],
            [0.0, -0.02, 0.025],
        ]
        radii = spec.get("radii") or [0.048, 0.030, 0.022, 0.018]
        nodes.append({
            "id": "limb_chain",
            "type": "sweep",
            "op": "union",
            "semantic_role": "limb",
            "points": [[float(c) for c in p] for p in pts],
            "radii": [float(r) for r in radii],
        })
        if spec.get("add_paw", True):
            p = pts[-1]
            nodes.append({
                "id": "paw",
                "type": "ellipsoid",
                "op": "union",
                "semantic_role": "paw",
                "radii": [0.024, 0.034, 0.016],
                "blend": 0.018,
                "transform": {"location": [p[0], p[1] - 0.018, max(0.016, p[2] - 0.010)]},
            })
    elif stype == "torso_neck":
        nodes = [
            {
                "id": "chest",
                "type": "ellipsoid",
                "op": "union",
                "semantic_role": "ribcage",
                "radii": [0.095, 0.145, 0.105],
                "transform": {"location": [0.0, -0.10, 0.0]},
            },
            {
                "id": "lumbar",
                "type": "ellipsoid",
                "op": "union",
                "semantic_role": "pelvis",
                "radii": [0.088, 0.130, 0.092],
                "blend": 0.08,
                "transform": {"location": [0.0, 0.15, 0.008]},
            },
            {
                "id": "neck",
                "type": "sweep",
                "op": "union",
                "semantic_role": "neck",
                "points": [[0.0, -0.17, 0.03], [0.0, -0.25, 0.10], [0.0, -0.30, 0.17]],
                "radii": [0.072, 0.056, 0.048],
                "blend": 0.065,
            },
        ]
    elif stype == "branching_organic":
        nodes = [
            {
                "id": "trunk",
                "type": "sweep",
                "op": "union",
                "semantic_role": "trunk",
                "points": [[0.0, 0.0, 0.0], [0.01, 0.0, 0.16], [0.0, 0.02, 0.30]],
                "radii": [0.055, 0.040, 0.028],
            },
            {
                "id": "branch_a",
                "type": "sweep",
                "op": "union",
                "semantic_role": "branch",
                "points": [[0.0, 0.0, 0.18], [0.10, 0.02, 0.28], [0.18, 0.04, 0.38]],
                "radii": [0.032, 0.022, 0.011],
                "blend": 0.03,
            },
            {
                "id": "branch_b",
                "type": "sweep",
                "op": "union",
                "semantic_role": "branch",
                "points": [[0.0, 0.0, 0.20], [-0.11, -0.02, 0.30], [-0.19, -0.03, 0.40]],
                "radii": [0.030, 0.020, 0.010],
                "blend": 0.03,
            },
        ]
    elif stype == "sphere":
        r = float(spec.get("radius", 0.25))
        nodes.append({"id": "sphere", "type": "sphere", "op": "union", "radius": r})
    elif stype == "capsule":
        nodes.append({
            "id": "capsule",
            "type": "capsule",
            "op": "union",
            "point_a": spec.get("point_a", [0.0, 0.0, -0.2]),
            "point_b": spec.get("point_b", [0.0, 0.0, 0.2]),
            "radius": float(spec.get("radius", 0.09)),
        })
    else:
        nodes = [
            {
                "id": "a",
                "type": "sphere",
                "op": "union",
                "radius": 0.22,
                "transform": {"location": [-0.14, 0.0, 0.0]},
            },
            {
                "id": "b",
                "type": "sphere",
                "op": "union",
                "radius": 0.19,
                "blend": blend,
                "transform": {"location": [0.15, 0.0, 0.04]},
            },
        ]

    # Auto-compute padded bounds from nodes if caller omitted them
    bounds = spec.get("bounds")
    if not bounds:
        xs_all, ys_all, zs_all = [], [], []
        for nd in nodes:
            loc = (nd.get("transform") or {}).get("location", [0.0, 0.0, 0.0])
            pad = float(nd.get("radius", 0.0)) + blend
            if nd["type"] == "ellipsoid":
                rx, ry, rz = nd["radii"]
                xs_all += [loc[0] - rx - pad, loc[0] + rx + pad]
                ys_all += [loc[1] - ry - pad, loc[1] + ry + pad]
                zs_all += [loc[2] - rz - pad, loc[2] + rz + pad]
            elif nd["type"] == "sweep":
                mr = max(nd["radii"]) + pad
                for p in nd["points"]:
                    xs_all += [p[0] - mr, p[0] + mr]
                    ys_all += [p[1] - mr, p[1] + mr]
                    zs_all += [p[2] - mr, p[2] + mr]
            elif nd["type"] == "capsule":
                mr = float(nd["radius"]) + pad
                for p in (nd["point_a"], nd["point_b"]):
                    xs_all += [p[0] - mr, p[0] + mr]
                    ys_all += [p[1] - mr, p[1] + mr]
                    zs_all += [p[2] - mr, p[2] + mr]
            else:
                xs_all += [loc[0] - pad, loc[0] + pad]
                ys_all += [loc[1] - pad, loc[1] + pad]
                zs_all += [loc[2] - pad, loc[2] + pad]
        margin = 0.08
        bounds = {
            "min": [round(min(xs_all) - margin, 4), round(min(ys_all) - margin, 4), round(min(zs_all) - margin, 4)],
            "max": [round(max(xs_all) + margin, 4), round(max(ys_all) + margin, 4), round(max(zs_all) + margin, 4)],
        }
    return {"schema_version": 1, "name": name, "bounds": bounds, "nodes": nodes}


def _run_blender_payload(payload: dict[str, Any], timeout_secs: int = MAX_TIMEOUT_SECS) -> dict[str, Any]:
    if not DEFAULT_BLENDER.is_file():
        return {"ok": False, "error": f"Blender executable not found: {DEFAULT_BLENDER}"}
    addon_dir = DEFAULT_BAB_ROOT / "addon"
    if not addon_dir.is_dir():
        return {"ok": False, "error": f"Out-of-tree BAB addon dir not found: {addon_dir}"}

    runner_code = r"""
import json, sys, os, math
import bpy, bmesh

payload = json.loads(sys.argv[-1])
sys.path.insert(0, payload["addon_dir"])
from claude_blender import shape_program as sp
from claude_blender import shape_program_scene as sps

action = payload["action"]

if action == "status":
    out = {
        "ok": True,
        "blender_version": bpy.app.version_string,
        "schema_version": sp.SCHEMA_VERSION,
        "supported_node_types": list(sp.SUPPORTED_NODE_TYPES),
        "supported_operations": list(sp.SUPPORTED_OPERATIONS),
        "limits": {
            "max_nodes": sp.MAX_NODES,
            "max_sweep_points": sp.MAX_SWEEP_POINTS,
            "min_resolution": sp.MIN_RESOLUTION,
            "max_resolution": sp.MAX_RESOLUTION,
            "max_grid_samples": sp.MAX_GRID_SAMPLES,
            "max_sdf_evaluations": sp.MAX_SDF_EVALUATIONS,
        },
        "license": "GPL-3.0-or-later (out-of-tree subprocess)",
    }
elif action == "sample_sdf":
    norm = sp.normalize_shape_program(payload["program"])
    pts = payload["points"]
    vals = sp.sample_shape_program(norm, pts)
    out = {
        "ok": True,
        "digest": sp.shape_program_digest(norm),
        "samples": [{"point": p, "signed_distance": v, "inside": v <= 0.0} for p, v in zip(pts, vals)],
    }
elif action == "compile":
    bpy.ops.wm.read_factory_settings(use_empty=True)
    res = sps.compile_shape_program(
        bpy.context,
        program=payload["program"],
        object_name=payload.get("object_name") or payload["program"].get("name") or "ShapeProgramMesh",
        meshing_mode=payload.get("meshing_mode", "uniform"),
        resolution=int(payload.get("resolution", 36)),
        smooth_iterations=int(payload.get("smooth_iterations", 1)),
        adaptive_base_depth=int(payload.get("adaptive_base_depth", 4)),
        adaptive_max_depth=int(payload.get("adaptive_max_depth", 6)),
        adaptive_error_threshold=float(payload.get("adaptive_error_threshold", 0.05)),
        refinement_regions=payload.get("refinement_regions"),
        color=tuple(payload.get("color", [0.76, 0.42, 0.22, 1.0])),
    )
    if res.get("ok"):
        obj = bpy.data.objects.get(res["object"])
        bm = bmesh.new()
        bm.from_mesh(obj.data)
        nm = sum(1 for e in bm.edges if not e.is_manifold)
        bd = sum(1 for e in bm.edges if e.is_boundary)
        vol = bm.calc_volume(signed=True)
        bm.free()
        res["qa"] = {"non_manifold_edges": nm, "boundary_edges": bd, "signed_volume": round(vol, 6)}
        if payload.get("blend_path"):
            bpy.ops.wm.save_as_mainfile(filepath=payload["blend_path"])
            res["blend_path"] = payload["blend_path"]
        if payload.get("glb_path"):
            bpy.ops.object.select_all(action="DESELECT")
            obj.select_set(True)
            bpy.context.view_layer.objects.active = obj
            bpy.ops.export_scene.gltf(filepath=payload["glb_path"], export_format="GLB", use_selection=True)
            res["glb_path"] = payload["glb_path"]
    out = res
elif action == "inspect":
    bpy.ops.wm.open_mainfile(filepath=payload["blend_path"])
    out = sps.inspect_shape_program(
        bpy.context,
        object_name=payload["object_name"],
        include_program=bool(payload.get("include_program", True)),
    )
elif action == "update":
    bpy.ops.wm.open_mainfile(filepath=payload["blend_path"])
    res = sps.update_shape_program(
        bpy.context,
        object_name=payload["object_name"],
        program=payload["program"],
        meshing_mode=payload.get("meshing_mode", "uniform"),
        resolution=int(payload.get("resolution", 36)),
        smooth_iterations=int(payload.get("smooth_iterations", 1)),
        adaptive_base_depth=int(payload.get("adaptive_base_depth", 4)),
        adaptive_max_depth=int(payload.get("adaptive_max_depth", 6)),
        adaptive_error_threshold=float(payload.get("adaptive_error_threshold", 0.05)),
        refinement_regions=payload.get("refinement_regions"),
    )
    if res.get("ok"):
        bpy.ops.wm.save_as_mainfile(filepath=payload.get("out_blend_path") or payload["blend_path"])
        if payload.get("glb_path"):
            obj = bpy.data.objects.get(res["object"])
            bpy.ops.object.select_all(action="DESELECT")
            obj.select_set(True)
            bpy.context.view_layer.objects.active = obj
            bpy.ops.export_scene.gltf(filepath=payload["glb_path"], export_format="GLB", use_selection=True)
            res["glb_path"] = payload["glb_path"]
    out = res
else:
    out = {"ok": False, "error": f"Unknown action: {action}"}

print("BAB_RESULT:" + json.dumps(out))
"""
    payload = dict(payload)
    payload["addon_dir"] = str(addon_dir)
    proc = subprocess.run(
        [
            str(DEFAULT_BLENDER),
            "-b",
            "--factory-startup",
            "--disable-autoexec",
            "--python-expr",
            runner_code,
            "--",
            json.dumps(payload),
        ],
        capture_output=True,
        text=True,
        timeout=timeout_secs,
        check=False,
    )
    for line in reversed(proc.stdout.splitlines()):
        if line.startswith("BAB_RESULT:"):
            data = json.loads(line[len("BAB_RESULT:") :])
            if isinstance(data, dict) and data.get("glb_path") and Path(data["glb_path"]).is_file():
                data["glb_sha256"] = _sha256(Path(data["glb_path"]))
                data["glb_bytes"] = Path(data["glb_path"]).stat().st_size
            return data
    return {
        "ok": False,
        "error": f"Blender exited {proc.returncode} without BAB_RESULT",
        "stderr_tail": proc.stderr[-1000:],
        "stdout_tail": proc.stdout[-500:],
    }


TOOLS = [
    {
        "name": "bab_status",
        "description": "Report out-of-tree Blender Agent Bridge Shape Program version, primitives, ops, and hard limits.",
        "inputSchema": {"type": "object", "properties": {}},
    },
    {
        "name": "bab_compile_shape_program",
        "description": "Compile a Shape Program V1 SDF graph to a watertight mesh (.blend + .glb) inside isolated headless Blender.",
        "inputSchema": {
            "type": "object",
            "required": ["program"],
            "properties": {
                "program": {"type": "object"},
                "object_name": {"type": "string"},
                "output_dir": {"type": "string"},
                "meshing_mode": {"type": "string", "enum": ["uniform", "adaptive_dual"]},
                "resolution": {"type": "integer", "minimum": 8, "maximum": 96},
                "smooth_iterations": {"type": "integer", "minimum": 0, "maximum": 8},
                "adaptive_base_depth": {"type": "integer", "minimum": 3, "maximum": 7},
                "adaptive_max_depth": {"type": "integer", "minimum": 3, "maximum": 9},
                "refinement_regions": {"type": "array"},
                "color": {"type": "array"},
            },
        },
    },
    {
        "name": "bab_compile_semantic_shape",
        "description": "Compile a compact semantic shape spec (animal_tail, skull_muzzle, limb, torso_neck, branching_organic, smooth_blend, sphere, capsule) via BAB SDF.",
        "inputSchema": {
            "type": "object",
            "required": ["semantic_spec"],
            "properties": {
                "semantic_spec": {"type": "object"},
                "output_dir": {"type": "string"},
                "meshing_mode": {"type": "string", "enum": ["uniform", "adaptive_dual"]},
                "resolution": {"type": "integer"},
                "color": {"type": "array"},
            },
        },
    },
    {
        "name": "bab_inspect_shape_program",
        "description": "Inspect stored canonical Shape Program JSON, mesh stats, and digest integrity on a .blend object.",
        "inputSchema": {
            "type": "object",
            "required": ["blend_path", "object_name"],
            "properties": {
                "blend_path": {"type": "string"},
                "object_name": {"type": "string"},
                "include_program": {"type": "boolean"},
            },
        },
    },
    {
        "name": "bab_update_shape_program",
        "description": "Recompile an existing Shape Program object inside a .blend while preserving transform, materials, and modifiers.",
        "inputSchema": {
            "type": "object",
            "required": ["blend_path", "object_name", "program"],
            "properties": {
                "blend_path": {"type": "string"},
                "out_blend_path": {"type": "string"},
                "glb_path": {"type": "string"},
                "object_name": {"type": "string"},
                "program": {"type": "object"},
                "meshing_mode": {"type": "string"},
                "resolution": {"type": "integer"},
            },
        },
    },
    {
        "name": "bab_sample_shape_program_sdf",
        "description": "Non-mutating SDF query at up to 512 object-local points (<=0 means inside the form).",
        "inputSchema": {
            "type": "object",
            "required": ["program", "points"],
            "properties": {
                "program": {"type": "object"},
                "points": {"type": "array"},
            },
        },
    },
]


def handle_tool_call(name: str, args: dict[str, Any]) -> dict[str, Any]:
    if name == "bab_status":
        return _run_blender_payload({"action": "status"})
    if name == "bab_sample_shape_program_sdf":
        return _run_blender_payload({
            "action": "sample_sdf",
            "program": args["program"],
            "points": args["points"],
        })
    if name == "bab_compile_shape_program":
        out_dir = _resolve_output_dir(args.get("output_dir"))
        obj_name = str(args.get("object_name") or args["program"].get("name") or "shape")
        stem = "".join(c if c.isalnum() or c in "-_" else "_" for c in obj_name)[:48] or "shape"
        return _run_blender_payload({
            "action": "compile",
            "program": args["program"],
            "object_name": obj_name,
            "meshing_mode": args.get("meshing_mode", "uniform"),
            "resolution": args.get("resolution", 36),
            "smooth_iterations": args.get("smooth_iterations", 1),
            "adaptive_base_depth": args.get("adaptive_base_depth", 4),
            "adaptive_max_depth": args.get("adaptive_max_depth", 6),
            "refinement_regions": args.get("refinement_regions"),
            "color": args.get("color", [0.76, 0.42, 0.22, 1.0]),
            "blend_path": str(out_dir / f"{stem}.blend"),
            "glb_path": str(out_dir / f"{stem}.glb"),
        })
    if name == "bab_compile_semantic_shape":
        prog = semantic_to_shape_program(args["semantic_spec"])
        return handle_tool_call("bab_compile_shape_program", {
            "program": prog,
            "object_name": prog["name"],
            "output_dir": args.get("output_dir"),
            "meshing_mode": args.get("meshing_mode", "uniform"),
            "resolution": args.get("resolution", 36),
            "color": args.get("color", [0.76, 0.42, 0.22, 1.0]),
        })
    if name == "bab_inspect_shape_program":
        return _run_blender_payload({
            "action": "inspect",
            "blend_path": str(Path(args["blend_path"]).resolve()),
            "object_name": args["object_name"],
            "include_program": args.get("include_program", True),
        })
    if name == "bab_update_shape_program":
        return _run_blender_payload({
            "action": "update",
            "blend_path": str(Path(args["blend_path"]).resolve()),
            "out_blend_path": str(Path(args["out_blend_path"]).resolve()) if args.get("out_blend_path") else None,
            "glb_path": str(Path(args["glb_path"]).resolve()) if args.get("glb_path") else None,
            "object_name": args["object_name"],
            "program": args["program"],
            "meshing_mode": args.get("meshing_mode", "uniform"),
            "resolution": args.get("resolution", 36),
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
                    "serverInfo": {"name": "nine-bab-shape-mcp", "version": "1.0.0"},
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
