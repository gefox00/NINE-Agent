#!/usr/bin/env python3
"""Shared read-only 5-angle Workbench renderer and welded/raw mesh QA inspector.

Used identically across Native, Blender Agent Bridge, sand3d, and Hybrid benchmarks
so visual renders and manifold metrics remain apples-to-apples.
Run via: blender -b --factory-startup --disable-autoexec --python scripts/render_glb_workbench.py -- <glb> <out_dir>
"""

import json
import math
import sys
from pathlib import Path

import bpy
import bmesh
from mathutils import Vector


def main() -> int:
    argv = sys.argv[sys.argv.index("--") + 1 :] if "--" in sys.argv else []
    if len(argv) < 2:
        print("Usage: render_glb_workbench.py -- <glb_path> <out_dir>", file=sys.stderr)
        return 2
    glb_path = Path(argv[0]).resolve()
    out_dir = Path(argv[1]).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    bpy.ops.wm.read_factory_settings(use_empty=True)
    bpy.ops.import_scene.gltf(filepath=str(glb_path))
    objs = [o for o in bpy.context.scene.objects if o.type == "MESH"]
    if not objs:
        print("QA_RESULT:" + json.dumps({"ok": False, "error": "no mesh objects"}))
        return 1

    # Compute world-space bounding box and raw + welded mesh topology stats
    all_pts = []
    raw_verts = raw_faces = raw_nm = raw_bd = 0
    welded_nm = welded_bd = welded_verts = welded_tris = 0
    for o in objs:
        for c in o.bound_box:
            all_pts.append(o.matrix_world @ Vector(c))
        bm = bmesh.new()
        bm.from_mesh(o.data)
        raw_verts += len(bm.verts)
        raw_faces += len(bm.faces)
        raw_nm += sum(1 for e in bm.edges if not e.is_manifold)
        raw_bd += sum(1 for e in bm.edges if e.is_boundary)
        # Weld split UV/normal seams so manifold check reflects actual surface topology
        bmesh.ops.remove_doubles(bm, verts=bm.verts[:], dist=1e-5)
        bmesh.ops.triangulate(bm, faces=bm.faces[:])
        welded_verts += len(bm.verts)
        welded_tris += len(bm.faces)
        welded_nm += sum(1 for e in bm.edges if not e.is_manifold)
        welded_bd += sum(1 for e in bm.edges if e.is_boundary)
        bm.free()

    bmin = Vector((min(p.x for p in all_pts), min(p.y for p in all_pts), min(p.z for p in all_pts)))
    bmax = Vector((max(p.x for p in all_pts), max(p.y for p in all_pts), max(p.z for p in all_pts)))
    center = (bmin + bmax) * 0.5
    size = bmax - bmin
    diag = max(0.05, size.length)

    # Workbench Studio render (works reliably headless without Cycles/GPU contention)
    scene = bpy.context.scene
    scene.render.engine = "BLENDER_WORKBENCH"
    scene.display.shading.light = "STUDIO"
    scene.display.shading.color_type = "MATERIAL"
    scene.render.resolution_x = 640
    scene.render.resolution_y = 480
    scene.render.image_settings.file_format = "PNG"
    scene.world = bpy.data.worlds.new("QAWorld")
    scene.world.color = (0.18, 0.19, 0.21)

    cam_data = bpy.data.cameras.new("QACam")
    cam_data.lens = 45.0
    cam = bpy.data.objects.new("QACam", cam_data)
    scene.collection.objects.link(cam)
    scene.camera = cam

    dist = diag * 1.45
    views = {
        "front": center + Vector((0.0, -dist, size.z * 0.05)),
        "side": center + Vector((dist, 0.0, size.z * 0.05)),
        "back": center + Vector((0.0, dist, size.z * 0.05)),
        "top": center + Vector((0.0, -0.01, dist)),
        "perspective": center + Vector((dist * 0.72, -dist * 0.72, dist * 0.42)),
    }
    renders = {}
    for vname, loc in views.items():
        cam.location = loc
        direction = center - loc
        cam.rotation_euler = direction.to_track_quat("-Z", "Y").to_euler()
        out_png = out_dir / f"{vname}.png"
        scene.render.filepath = str(out_png)
        bpy.ops.render.render(write_still=True)
        renders[vname] = str(out_png)

    res = {
        "ok": True,
        "glb": str(glb_path),
        "mesh_objects": len(objs),
        "world_size_m": [round(size.x, 4), round(size.y, 4), round(size.z, 4)],
        "raw": {"verts": raw_verts, "faces": raw_faces, "non_manifold": raw_nm, "boundary": raw_bd},
        "welded": {"verts": welded_verts, "tris": welded_tris, "non_manifold": welded_nm, "boundary": welded_bd},
        "renders": renders,
    }
    print("QA_RESULT:" + json.dumps(res))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
