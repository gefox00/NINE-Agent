#!/usr/bin/env python3
"""
Clean-Room Procedural Quadruped Fox Generator (Blender 4.x / 5.x compatible).
Zero copying or linking of external .blend assets. Uses pure math Loft/Sweep
cross-sections, Catmull-Rom subdivision smoothing, closed manifold bmesh capping,
multi-material + smooth CoatColor vertex attributes, IK limb rig, configurable
multi-tail bone chains, 5-angle Workbench studio renders, and automated quality checks.
"""

from __future__ import annotations

import argparse
import json
import math
import sys
from pathlib import Path
from typing import Any

import bmesh
import bpy
from mathutils import Vector


def _parse_args() -> argparse.Namespace:
    argv = sys.argv
    if "--" in argv:
        argv = argv[argv.index("--") + 1 :]
    else:
        argv = []
    ap = argparse.ArgumentParser(description="Clean-room procedural fox generator")
    ap.add_argument("--preset", required=True, help="Preset JSON path")
    ap.add_argument("--out-dir", required=True, help="Output directory")
    ap.add_argument("--overrides", default="", help="Optional JSON string overriding preset keys")
    ap.add_argument("--skip-render", action="store_true")
    ap.add_argument("--res-x", type=int, default=640)
    ap.add_argument("--res-y", type=int, default=480)
    ap.add_argument("--subsurf", type=int, default=1, help="Subdivision surface viewport/render levels")
    return ap.parse_args(argv)


def _clear_scene() -> None:
    bpy.ops.wm.read_factory_settings(use_empty=True)


def _make_material(name: str, rgba: list[float], roughness: float = 0.82, metallic: float = 0.0) -> bpy.types.Material:
    mat = bpy.data.materials.new(name=name)
    # Blender 5.x initializes node_tree automatically; avoid DeprecationWarning
    if getattr(mat, "node_tree", None) is None:
        mat.use_nodes = True
    mat.diffuse_color = tuple(float(x) for x in rgba[:4])
    mat.roughness = roughness
    nt = mat.node_tree
    if nt is not None:
        bsdf = next((n for n in nt.nodes if n.type == "BSDF_PRINCIPLED"), None)
        if bsdf:
            bsdf.inputs["Base Color"].default_value = tuple(float(x) for x in rgba[:4])
            bsdf.inputs["Roughness"].default_value = roughness
            bsdf.inputs["Metallic"].default_value = metallic
    return mat


def _cubic_bezier(p0: Vector, p1: Vector, p2: Vector, p3: Vector, t: float) -> Vector:
    u = 1.0 - t
    return (u**3) * p0 + 3 * (u**2) * t * p1 + 3 * u * (t**2) * p2 + (t**3) * p3


def _bezier_tangent(p0: Vector, p1: Vector, p2: Vector, p3: Vector, t: float) -> Vector:
    u = 1.0 - t
    d = 3 * (u**2) * (p1 - p0) + 6 * u * t * (p2 - p1) + 3 * (t**2) * (p3 - p2)
    return d.normalized() if d.length > 1e-6 else Vector((0.0, 1.0, 0.0))


def _frame_from_tangent(tangent: Vector, up_hint: Vector = Vector((0.0, 0.0, 1.0))) -> tuple[Vector, Vector]:
    t = tangent.normalized()
    uh = up_hint if abs(t.dot(up_hint)) < 0.94 else Vector((1.0, 0.0, 0.0))
    right = t.cross(uh).normalized()
    up = right.cross(t).normalized()
    return right, up


def _interp_stations(raw: list[dict[str, Any]], samples: int) -> list[dict[str, Any]]:
    """Smoothly resamples loft stations via piecewise linear + cosine easing."""
    if samples <= len(raw) or len(raw) < 2:
        return raw
    out = []
    n = len(raw) - 1
    for s in range(samples):
        u = s / (samples - 1)
        f = u * n
        i0 = min(n - 1, int(f))
        i1 = i0 + 1
        a = f - i0
        # Smoothstep for softer curvature transitions
        w = a * a * (3.0 - 2.0 * a)
        p0, p1 = raw[i0], raw[i1]
        c = p0["center"].lerp(p1["center"], a)
        tang = p0["tangent"].lerp(p1["tangent"], w).normalized()
        up_hint = p0.get("up_hint", Vector((0.0, 0.0, 1.0)))
        r_vec, u_vec = _frame_from_tangent(tang, up_hint)
        out.append({
            "center": c,
            "tangent": tang,
            "right": r_vec,
            "up": u_vec,
            "rx": p0["rx"] * (1.0 - w) + p1["rx"] * w,
            "rz": p0["rz"] * (1.0 - w) + p1["rz"] * w,
            "keel": p0.get("keel", 0.0) * (1.0 - w) + p1.get("keel", 0.0) * w,
            "scallop": p0.get("scallop", 0.0) * (1.0 - w) + p1.get("scallop", 0.0) * w,
            "scallop_n": p0.get("scallop_n", 8),
            "squash_top": p0.get("squash_top", 1.0) * (1.0 - w) + p1.get("squash_top", 1.0) * w,
            "squash_bot": p0.get("squash_bot", 1.0) * (1.0 - w) + p1.get("squash_bot", 1.0) * w,
            "t": u,
            "cap_ext": p0.get("cap_ext", 0.004) if s == 0 else p1.get("cap_ext", 0.004),
        })
    return out


def create_loft_object(
    name: str,
    stations: list[dict[str, Any]],
    segs: int,
    materials: list[bpy.types.Material],
    color_fn: Any,
    mat_idx_fn: Any,
    collection: bpy.types.Collection,
    subsurf_levels: int = 1,
    resample_to: int = 0,
) -> bpy.types.Object:
    """Builds a closed, smooth, manifold Loft/Sweep mesh from cross-section stations."""
    if resample_to > len(stations):
        stations = _interp_stations(stations, resample_to)
    bm = bmesh.new()
    rings: list[list[bmesh.types.BMVert]] = []
    ring_meta: list[dict[str, Any]] = []
    for st in stations:
        c: Vector = st["center"]
        right: Vector = st["right"]
        up: Vector = st["up"]
        rx = max(0.002, float(st["rx"]))
        rz = max(0.002, float(st["rz"]))
        keel = float(st.get("keel", 0.0))
        scallop = float(st.get("scallop", 0.0))
        scallop_n = int(st.get("scallop_n", 6))
        squash_top = float(st.get("squash_top", 1.0))
        squash_bot = float(st.get("squash_bot", 1.0))
        ring = []
        for i in range(segs):
            ang = 2.0 * math.pi * i / segs
            ca = math.cos(ang)
            sa = math.sin(ang)
            rad_mul = 1.0 + scallop * math.cos(scallop_n * ang)
            x_off = rx * ca * rad_mul
            z_off = rz * sa * rad_mul
            if sa > 0:
                z_off *= squash_top
            else:
                z_off *= squash_bot
                x_off *= 1.0 - keel * abs(sa)
            pt = c + right * x_off + up * z_off
            ring.append(bm.verts.new(pt))
        rings.append(ring)
        ring_meta.append(st)

    for r_i in range(len(rings) - 1):
        r0 = rings[r_i]
        r1 = rings[r_i + 1]
        t_mid = 0.5 * (ring_meta[r_i].get("t", 0.0) + ring_meta[r_i + 1].get("t", 0.0))
        for i in range(segs):
            j = (i + 1) % segs
            try:
                f = bm.faces.new((r0[i], r0[j], r1[j], r1[i]))
                f.smooth = True
                fc = f.calc_center_median()
                f.material_index = int(mat_idx_fn(fc, t_mid, f.normal))
            except ValueError:
                pass

    # Cap start and end with single center vertex triangles (closed manifold!)
    start_c = bm.verts.new(stations[0]["center"] - stations[0]["tangent"] * float(stations[0].get("cap_ext", 0.004)))
    for i in range(segs):
        j = (i + 1) % segs
        try:
            f = bm.faces.new((rings[0][j], rings[0][i], start_c))
            f.smooth = True
            f.material_index = int(mat_idx_fn(f.calc_center_median(), 0.0, f.normal))
        except ValueError:
            pass

    end_c = bm.verts.new(stations[-1]["center"] + stations[-1]["tangent"] * float(stations[-1].get("cap_ext", 0.004)))
    for i in range(segs):
        j = (i + 1) % segs
        try:
            f = bm.faces.new((rings[-1][i], rings[-1][j], end_c))
            f.smooth = True
            f.material_index = int(mat_idx_fn(f.calc_center_median(), 1.0, f.normal))
        except ValueError:
            pass

    bmesh.ops.recalc_face_normals(bm, faces=bm.faces)
    me = bpy.data.meshes.new(name + "_Mesh")
    bm.to_mesh(me)
    bm.free()

    for m in materials:
        me.materials.append(m)

    # Populate smooth vertex color attribute CoatColor.
    # BYTE_COLOR stores linear values, while preset colors are sRGB, so
    # convert before assignment (otherwise dark colors render too bright).
    def _srgb_to_linear(c: float) -> float:
        c = max(0.0, min(1.0, c))
        return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4
    ca = me.color_attributes.new(name="CoatColor", type="BYTE_COLOR", domain="CORNER")
    for poly in me.polygons:
        for li in poly.loop_indices:
            vi = me.loops[li].vertex_index
            co = me.vertices[vi].co
            col = color_fn(co, poly.material_index)
            ca.data[li].color = (_srgb_to_linear(col[0]), _srgb_to_linear(col[1]), _srgb_to_linear(col[2]), float(col[3]))

    # Connect CoatColor vertex colors to every material's Principled Base Color
    # (otherwise the attribute is stored but never rendered).
    for m in materials:
        nt = getattr(m, "node_tree", None)
        if nt is None:
            continue
        if any(n.type == "VERTEX_COLOR" for n in nt.nodes):
            continue
        bsdf = next((n for n in nt.nodes if n.type == "BSDF_PRINCIPLED"), None)
        if bsdf is None:
            continue
        vc = nt.nodes.new(type="ShaderNodeVertexColor")
        vc.layer_name = "CoatColor"
        nt.links.new(vc.outputs["Color"], bsdf.inputs["Base Color"])

    obj = bpy.data.objects.new(name, me)
    if subsurf_levels > 0:
        ss = obj.modifiers.new(name="Subsurf", type="SUBSURF")
        ss.levels = subsurf_levels
        ss.render_levels = subsurf_levels
    collection.objects.link(obj)
    return obj


def _lerp_c(c0: list[float], c1: list[float], t: float) -> list[float]:
    t = max(0.0, min(1.0, t))
    return [c0[i] * (1.0 - t) + c1[i] * t for i in range(4)]


def build_fox(preset: dict[str, Any], subsurf_levels: int = 1) -> tuple[dict[str, Any], bpy.types.Object]:
    _clear_scene()
    col = bpy.data.collections.new("NINE_Fox")
    bpy.context.scene.collection.children.link(col)

    sc = float(preset.get("body_scale", 1.0))
    fluff = float(preset.get("winter_fluff", 1.0))
    ruff_sc = float(preset.get("ruff_scale", 1.0))
    tdepth = float(preset.get("torso_depth", 1.0))
    ear_sc = float(preset.get("ear_scale", 1.0))
    muz_len = float(preset.get("muzzle_length", 0.145)) * sc
    tail_count = max(1, int(preset.get("tail_count", 1)))
    tail_bones_per = max(3, int(preset.get("tail_bones_per_tail", 8)))
    tail_len = float(preset.get("tail_length", 0.56)) * sc
    tail_plush = float(preset.get("tail_plushness", 1.0))
    tail_fan = float(preset.get("tail_fan_deg", 0.0))
    tail_lift = float(preset.get("tail_lift", 0.04)) * sc
    tail_curl = float(preset.get("tail_curl", 0.09)) * sc
    sock_h = float(preset.get("sock_height", 0.16)) * sc
    tip_frac = float(preset.get("tip_fraction", 0.22))

    # Optional cycle-refinement overrides
    eye_scale = float(preset.get("eye_scale", 1.50))
    ear_spread = float(preset.get("ear_spread", 0.082))
    ear_tilt_x = float(preset.get("ear_tilt_x", 0.28))
    ruff_bulge = float(preset.get("ruff_bulge", 0.86))
    tail_belly_mul = float(preset.get("tail_belly_mul", 0.82))
    tail_drop = float(preset.get("tail_drop", -0.065))
    tail_scallop = float(preset.get("tail_scallop", 0.028))
    leg_tuck_r = float(preset.get("leg_tuck_r", 0.032))

    c_pri = preset["coat_primary"]
    c_bel = preset["coat_belly"]
    c_drk = preset["coat_dark"]
    c_tip = preset["coat_tip"]
    c_ear = preset["ear_inner"]
    c_eye = preset["eye_iris"]
    c_nos = preset["nose_dark"]
    mats = [
        _make_material("Coat_Primary", c_pri, roughness=0.84),
        _make_material("Coat_Belly", c_bel, roughness=0.86),
        _make_material("Coat_Dark", c_drk, roughness=0.78),
        _make_material("Coat_Tip", c_tip, roughness=0.86),
        _make_material("Ear_Inner", c_ear, roughness=0.90),
        _make_material("Eye_Iris", c_eye, roughness=0.05),
        _make_material("Nose_Dark", c_nos, roughness=0.20),
    ]

    def _base_vcol(_co: Vector, mat_i: int) -> list[float]:
        return [c_pri, c_bel, c_drk, c_tip, c_ear, c_eye, c_nos][max(0, min(6, mat_i))]

    parts: list[bpy.types.Object] = []

    # --- 1. Torso & Neck (forward = -Y, rump = +Y, resampled smoothly to 24 stations) ---
    torso_ctrl = [
        (0.37, 0.425, 0.048, 0.052, 0.04, 1.0, 1.0, 0.0),
        (0.33, 0.435, 0.098, 0.104, 0.08, 1.0, 0.96, 0.0),
        (0.24, 0.440, 0.118, 0.120, 0.10, 1.02, 0.98, 0.0),
        (0.14, 0.430, 0.098, 0.104, 0.12, 1.0, 1.00, 0.0),
        (0.02, 0.422, 0.096, 0.114, 0.15, 0.98, 1.05, 0.0),
        (-0.10, 0.415, 0.112, 0.130 * tdepth, 0.18, 0.98, 1.12, 0.0),
        (-0.21, 0.422, 0.114, 0.132 * tdepth, 0.20, 0.98, 1.10, 0.0),
        (-0.30, 0.448, 0.096, 0.110, 0.14, 1.0, 1.04, 0.0),
        (-0.36, 0.495, 0.080, 0.088, 0.05, 1.0, 1.0, 0.0),
        (-0.41, 0.548, 0.072, 0.078, 0.0, 1.0, 1.0, 0.0),
        (-0.44, 0.588, 0.068, 0.072, 0.0, 1.0, 1.0, 0.0),
    ]
    torso_sts = []
    for i, (y, z, rx, rz, keel, st_t, sb_t, scal) in enumerate(torso_ctrl):
        y_n, z_n = (torso_ctrl[i + 1][0], torso_ctrl[i + 1][1]) if i < len(torso_ctrl) - 1 else (y - 0.04, z + 0.03)
        y_p, z_p = (torso_ctrl[i - 1][0], torso_ctrl[i - 1][1]) if i > 0 else (y + 0.04, z - 0.01)
        tang = Vector((0.0, (y_n - y_p) * sc, (z_n - z_p) * sc)).normalized()
        r_vec, u_vec = _frame_from_tangent(tang)
        torso_sts.append({
            "center": Vector((0.0, y * sc, z * sc)),
            "tangent": tang,
            "right": r_vec,
            "up": u_vec,
            "rx": rx * sc * (0.94 + 0.06 * fluff) if i >= 8 else rx * sc * fluff,
            "rz": rz * sc * (0.94 + 0.06 * fluff) if i >= 8 else rz * sc * fluff,
            "keel": keel,
            "squash_top": st_t,
            "squash_bot": sb_t,
            "scallop": scal,
            "scallop_n": 8,
            "t": i / (len(torso_ctrl) - 1),
            "cap_ext": 0.008 * sc,
        })

    def _torso_mat(fc: Vector, _t: float, n: Vector) -> int:
        if fc.y < -0.14 * sc and fc.z < 0.43 * sc and abs(fc.x) < 0.08 * sc and n.z < 0.25:
            return 1
        if fc.z < 0.35 * sc and n.z < -0.15:
            return 1
        if fc.y < -0.32 * sc and n.y < -0.35 and fc.z < 0.56 * sc:
            return 1
        return 0

    def _torso_vcol(co: Vector, mat_i: int) -> list[float]:
        # Smooth organic gradient into cream belly/chest (eliminates jagged seam)
        t_belly = 0.0
        if co.y < -0.10 * sc and co.z < 0.45 * sc:
            t_belly = max(t_belly, min(1.0, (0.45 * sc - co.z) / (0.14 * sc)))
        if co.y < -0.32 * sc and co.z < 0.56 * sc:
            t_belly = max(t_belly, min(1.0, (-0.32 * sc - co.y) / (0.09 * sc)))
        col = _lerp_c(c_pri, c_bel, t_belly)
        # Optional dorsal dark stripe (gray fox diagnostic): smooth vertex-color
        # band along the spine, fading at both ends and at the band edges.
        if preset.get("back_stripe", False) and co.z > 0.38 * sc:
            y0 = float(preset.get("back_stripe_y0", -0.30)) * sc
            y1 = float(preset.get("back_stripe_y1", 0.30)) * sc
            w = float(preset.get("back_stripe_width", 0.018)) * sc
            if y0 < co.y < y1:
                edge = max(0.0, 1.0 - abs(co.x) / max(w, 1e-6))
                edge = edge * edge * (3.0 - 2.0 * edge)
                fade = min(1.0, (co.y - y0) / (0.06 * sc), (y1 - co.y) / (0.06 * sc))
                col = _lerp_c(col, c_drk, max(0.0, min(1.0, edge * fade)))
        # Gray-fox grizzled dorsal shading: darken the upper back slightly
        # (not a stripe) so the coat reads as salt-and-pepper from the side.
        if preset.get("grizzle_back", False) and co.z > 0.52 * sc:
            col = _lerp_c(col, c_drk, 0.10)
        return col

    parts.append(create_loft_object("Body_Torso", torso_sts, 28, mats, _torso_vcol, _torso_mat, col, subsurf_levels, resample_to=22))

    # --- 2. Smoothly Integrated Fluffy Chest Bib / Mane (no jagged shield!) ---
    ruff_ctrl = [
        (-0.22, 0.365, 0.068 * ruff_sc, 0.064 * ruff_sc),
        (-0.27, 0.398, 0.098 * ruff_sc * ruff_bulge, 0.098 * ruff_sc * ruff_bulge),
        (-0.34, 0.468, 0.098 * ruff_sc * ruff_bulge, 0.092 * ruff_sc * ruff_bulge),
        (-0.39, 0.535, 0.078 * ruff_sc, 0.072 * ruff_sc),
    ]
    ruff_sts = []
    for i, (y, z, rx, rz) in enumerate(ruff_ctrl):
        tang = Vector((0.0, -0.74, 0.67)).normalized()
        r_vec, u_vec = _frame_from_tangent(tang)
        ruff_sts.append({
            "center": Vector((0.0, y * sc, z * sc)),
            "tangent": tang,
            "right": r_vec,
            "up": u_vec,
            "rx": rx * sc,
            "rz": rz * sc,
            "scallop": 0.032 * ruff_sc,
            "scallop_n": 10,
            "squash_bot": 1.12,
            "t": i / (len(ruff_ctrl) - 1),
            "cap_ext": 0.008 * sc,
        })
    parts.append(create_loft_object(
        "Chest_Ruff",
        ruff_sts,
        28,
        mats,
        lambda co, _m: _lerp_c(c_pri, c_bel, min(1.0, max(0.0, (-0.25 * sc - co.y) / (0.11 * sc)))),
        lambda fc, t, n: 1 if (n.y < -0.18 or fc.z < 0.45 * sc) else 0,
        col,
        subsurf_levels,
        resample_to=12,
    ))

    def _head_vcol(co, c_pri, c_bel, c_drk, sc, preset):
        col = _lerp_c(c_pri, c_bel, min(1.0, max(0.0, (0.585 * sc - co.z) / (0.036 * sc))))
        if preset.get("face_stripe", False):
            # Dark band on each cheek running from the eye (y ~ -0.44, z ~ 0.63)
            # down through the cheek toward the muzzle (y ~ -0.50, z ~ 0.58).
            # Drawn on both sides (|x| > 0.03) so it reads from side views.
            band = 0.63 * sc - 0.10 * sc * (co.y + 0.44 * sc) / (0.06 * sc)
            d = abs(co.z - band)
            if -0.52 * sc < co.y < -0.40 * sc and abs(co.x) > 0.03 * sc and d < 0.028 * sc:
                col = _lerp_c(col, c_drk, max(0.0, 1.0 - d / (0.028 * sc)))
        return col

    # --- 3. Head & Cheek Fur ---
    head_base = Vector((0.0, -0.415 * sc, 0.600 * sc))
    head_ctrl = [
        (0.075, -0.020, 0.072, 0.070, 0.0),
        (0.030, 0.005, 0.106 * (0.94 + 0.06 * fluff), 0.088, 0.028),
        (-0.025, 0.012, 0.120 * (0.94 + 0.06 * fluff), 0.090, 0.035),
        (-0.075, 0.004, 0.096, 0.076, 0.015),
        (-0.125, -0.012, 0.062, 0.054, 0.0),
    ]
    head_sts = []
    for i, (dy, dz, rx, rz, scal) in enumerate(head_ctrl):
        tang = Vector((0.0, -0.97, -0.24)).normalized()
        r_vec, u_vec = _frame_from_tangent(tang)
        head_sts.append({
            "center": head_base + Vector((0.0, dy * sc, dz * sc)),
            "tangent": tang,
            "right": r_vec,
            "up": u_vec,
            "rx": rx * sc,
            "rz": rz * sc,
            "scallop": scal * fluff,
            "scallop_n": 6,
            "squash_top": 0.94,
            "squash_bot": 0.88,
            "t": i / (len(head_ctrl) - 1),
            "cap_ext": 0.008 * sc,
        })
    parts.append(create_loft_object(
        "Head",
        head_sts,
        28,
        mats,
        lambda co, _m: _head_vcol(co, c_pri, c_bel, c_drk, sc, preset),
        lambda fc, _t, _n: 1 if (fc.z < 0.582 * sc and abs(fc.x) > 0.028 * sc) or (fc.z < 0.562 * sc) else 0,
        col,
        subsurf_levels,
        resample_to=14,
    ))

    # --- 4. Seamlessly Bridged Muzzle / Snout & Nose ---
    muz_start = head_base + Vector((0.0, -0.082 * sc, -0.014 * sc))
    muz_dir = Vector((0.0, -0.965, -0.262)).normalized()
    mr, mu = _frame_from_tangent(muz_dir)
    muz_sts = [
        {"center": muz_start, "tangent": muz_dir, "right": mr, "up": mu, "rx": 0.068 * sc, "rz": 0.056 * sc, "t": 0.0},
        {"center": muz_start + muz_dir * (muz_len * 0.36), "tangent": muz_dir, "right": mr, "up": mu, "rx": 0.042 * sc, "rz": 0.036 * sc, "t": 0.36},
        {"center": muz_start + muz_dir * (muz_len * 0.72), "tangent": muz_dir, "right": mr, "up": mu, "rx": 0.028 * sc, "rz": 0.025 * sc, "t": 0.72},
        {"center": muz_start + muz_dir * (muz_len + 0.015 * sc), "tangent": muz_dir, "right": mr, "up": mu, "rx": 0.020 * sc, "rz": 0.017 * sc, "t": 1.0, "cap_ext": 0.005 * sc},
    ]
    parts.append(create_loft_object(
        "Muzzle",
        muz_sts,
        24,
        mats,
        lambda co, _m: _lerp_c(c_pri, c_bel, min(1.0, max(0.0, (0.578 * sc - co.z) / (0.03 * sc)))),
        lambda fc, _t, n: 1 if n.z < -0.15 or (fc.z < 0.562 * sc) else 0,
        col,
        subsurf_levels,
        resample_to=12,
    ))

    nose_c = muz_start + muz_dir * (muz_len + 0.018 * sc)
    nose_sts = [
        {"center": nose_c - muz_dir * 0.014 * sc, "tangent": muz_dir, "right": mr, "up": mu, "rx": 0.019 * sc, "rz": 0.015 * sc, "t": 0.0},
        {"center": nose_c + muz_dir * 0.006 * sc, "tangent": muz_dir, "right": mr, "up": mu, "rx": 0.020 * sc, "rz": 0.014 * sc, "squash_bot": 0.72, "t": 0.6},
        {"center": nose_c + muz_dir * 0.015 * sc, "tangent": muz_dir, "right": mr, "up": mu, "rx": 0.010 * sc, "rz": 0.008 * sc, "t": 1.0},
    ]
    parts.append(create_loft_object("Nose", nose_sts, 18, mats, _base_vcol, lambda *_: 6, col, subsurf_levels))

    # --- 5. Sculpted Ears (wider triangular silhouette, visible inner fur facing -Y, dark tips) ---
    for side_label, sx in (("L", -1.0), ("R", 1.0)):
        e_base = head_base + Vector((sx * ear_spread * sc, -0.008 * sc, 0.052 * sc))
        e_dir = Vector((sx * (ear_tilt_x * 0.85), -0.06, 0.95)).normalized()
        er, eu = _frame_from_tangent(e_dir, Vector((0.0, 1.0, 0.0)))
        ear_h = 0.155 * sc * ear_sc
        ear_sts = [
            {"center": e_base - e_dir * 0.020 * sc, "tangent": e_dir, "right": er, "up": eu, "up_hint": Vector((0.0, 1.0, 0.0)), "rx": 0.056 * sc * ear_sc, "rz": 0.028 * sc, "t": 0.0},
            {"center": e_base + e_dir * (ear_h * 0.34), "tangent": e_dir, "right": er, "up": eu, "up_hint": Vector((0.0, 1.0, 0.0)), "rx": 0.048 * sc * ear_sc, "rz": 0.022 * sc, "squash_bot": 0.45, "t": 0.34},
            {"center": e_base + e_dir * (ear_h * 0.72), "tangent": e_dir, "right": er, "up": eu, "up_hint": Vector((0.0, 1.0, 0.0)), "rx": 0.026 * sc * ear_sc, "rz": 0.013 * sc, "squash_bot": 0.48, "t": 0.72},
            {"center": e_base + e_dir * ear_h, "tangent": e_dir, "right": er, "up": eu, "up_hint": Vector((0.0, 1.0, 0.0)), "rx": 0.009 * sc, "rz": 0.006 * sc, "t": 1.0, "cap_ext": 0.004 * sc},
        ]

        def _ear_mat(_fc: Vector, t: float, n: Vector) -> int:
            if t > 0.74:
                return 2
            if n.y < -0.20 and 0.08 < t < 0.74:
                return 4
            return 0

        def _ear_vcol(co: Vector, mat_i: int, eb_z: float = e_base.z, eh: float = ear_h) -> list[float]:
            t = max(0.0, min(1.0, (co.z - eb_z) / max(1e-4, eh)))
            if t > 0.68:
                return _lerp_c(c_pri, c_drk, min(1.0, (t - 0.68) / 0.22))
            if mat_i == 4:
                return _lerp_c(c_pri, c_ear, min(1.0, 0.85))
            return c_pri

        parts.append(create_loft_object(f"Ear_{side_label}", ear_sts, 22, mats, _ear_vcol, _ear_mat, col, subsurf_levels, resample_to=12))

    # --- 6. Expressive Glossy Amber Eyes + Crisp Dark Eyeliner Rim ---
    for side_label, sx in (("L", -1.0), ("R", 1.0)):
        eye_c = head_base + Vector((sx * 0.056 * sc, -0.098 * sc, 0.020 * sc))
        e_dir = Vector((sx * 0.50, -0.86, 0.08)).normalized()
        er, eu = _frame_from_tangent(e_dir)
        rim_sts = [
            {"center": eye_c - e_dir * 0.018 * sc, "tangent": e_dir, "right": er, "up": eu, "rx": 0.019 * sc * eye_scale, "rz": 0.016 * sc * eye_scale, "t": 0.0},
            {"center": eye_c + e_dir * 0.004 * sc, "tangent": e_dir, "right": er, "up": eu, "rx": 0.021 * sc * eye_scale, "rz": 0.017 * sc * eye_scale, "t": 0.5},
            {"center": eye_c + e_dir * 0.010 * sc, "tangent": e_dir, "right": er, "up": eu, "rx": 0.015 * sc * eye_scale, "rz": 0.012 * sc * eye_scale, "t": 1.0},
        ]
        parts.append(create_loft_object(f"EyeRim_{side_label}", rim_sts, 18, mats, lambda *_: c_nos, lambda *_: 6, col, subsurf_levels))
        eye_sts = [
            {"center": eye_c - e_dir * 0.004 * sc, "tangent": e_dir, "right": er, "up": eu, "rx": 0.015 * sc * eye_scale, "rz": 0.013 * sc * eye_scale, "t": 0.0},
            {"center": eye_c + e_dir * 0.010 * sc, "tangent": e_dir, "right": er, "up": eu, "rx": 0.016 * sc * eye_scale, "rz": 0.014 * sc * eye_scale, "t": 0.5},
            {"center": eye_c + e_dir * 0.016 * sc, "tangent": e_dir, "right": er, "up": eu, "rx": 0.010 * sc * eye_scale, "rz": 0.008 * sc * eye_scale, "t": 1.0},
        ]
        parts.append(create_loft_object(f"Eye_{side_label}", eye_sts, 18, mats, _base_vcol, lambda *_: 5, col, subsurf_levels))

    def _leg_vcol(co, c_pri, c_drk, sh, sc, preset):
        if preset.get("leg_russet", False):
            # Russet lower legs fading into the gray upper leg; only the
            # very foot stays dark.
            russet = [0.55, 0.32, 0.16, 1.0]
            t = min(1.0, max(0.0, (co.z - 0.02 * sc) / (0.30 * sc)))
            col = _lerp_c(russet, c_pri, t)
            if co.z < 0.03 * sc:
                col = _lerp_c(col, c_drk, 0.6)
            return col
        return _lerp_c(c_drk, c_pri, min(1.0, max(0.0, (co.z - sh * 0.85) / (sh * 0.35))))

    # --- 7. Smoothly Blended Limbs (tapered shoulder/thigh roots tucked INSIDE torso!) ---
    leg_specs = {
        "FL": (-0.068, -0.21, [
            (0.01, 0.455, leg_tuck_r, leg_tuck_r),  # tucked smoothly inside ribcage!
            (0.00, 0.39, 0.056, 0.066),
            (0.008, 0.30, 0.036, 0.042),
            (0.00, 0.175, 0.026, 0.028),
            (-0.006, 0.062, 0.022, 0.023),
            (-0.022, 0.028, 0.028, 0.024),
            (-0.052, 0.015, 0.031, 0.015),
        ]),
        "FR": (0.068, -0.21, [
            (0.01, 0.455, leg_tuck_r, leg_tuck_r),
            (0.00, 0.39, 0.056, 0.066),
            (0.008, 0.30, 0.036, 0.042),
            (0.00, 0.175, 0.026, 0.028),
            (-0.006, 0.062, 0.022, 0.023),
            (-0.022, 0.028, 0.028, 0.024),
            (-0.052, 0.015, 0.031, 0.015),
        ]),
        "BL": (-0.072, 0.245, [
            (-0.01, 0.465, leg_tuck_r * 1.1, leg_tuck_r * 1.1),  # tucked inside pelvis!
            (0.00, 0.405, 0.066, 0.078),
            (-0.026, 0.315, 0.050, 0.060),
            (0.042, 0.195, 0.028, 0.033),
            (0.028, 0.068, 0.022, 0.024),
            (0.006, 0.028, 0.028, 0.023),
            (-0.024, 0.015, 0.030, 0.015),
        ]),
        "BR": (0.072, 0.245, [
            (-0.01, 0.465, leg_tuck_r * 1.1, leg_tuck_r * 1.1),
            (0.00, 0.405, 0.066, 0.078),
            (-0.026, 0.315, 0.050, 0.060),
            (0.042, 0.195, 0.028, 0.033),
            (0.028, 0.068, 0.022, 0.024),
            (0.006, 0.028, 0.028, 0.023),
            (-0.024, 0.015, 0.030, 0.015),
        ]),
    }
    paw_bones_info: dict[str, list[Vector]] = {}
    leg_thick = float(preset.get("leg_thickness", 1.0))
    for leg_key, (lx, ly, pts) in leg_specs.items():
        # Shift root slightly inward toward spine center for seamless flank transition
        x_in = lx * 0.65
        sts = []
        world_pts: list[Vector] = []
        for i, (dy, z, rx, rz) in enumerate(pts):
            cx = x_in if i == 0 else (lx * 0.90 if i == 1 else lx)
            c = Vector((cx * sc, (ly + dy) * sc, z * sc))
            if i >= 1:
                world_pts.append(c)
            if i < len(pts) - 1:
                nxt_x = lx * 0.90 if i == 0 else lx
                nxt = Vector((nxt_x * sc, (ly + pts[i + 1][0]) * sc, pts[i + 1][1] * sc))
                tang = (nxt - c).normalized()
            else:
                prv = Vector((lx * sc, (ly + pts[i - 1][0]) * sc, pts[i - 1][1] * sc))
                tang = (c - prv).normalized()
            r_vec, u_vec = _frame_from_tangent(tang, Vector((0.0, -1.0, 0.0)))
            is_upper = i <= 2
            sts.append({
                "center": c,
                "tangent": tang,
                "right": r_vec,
                "up": u_vec,
                "up_hint": Vector((0.0, -1.0, 0.0)),
                "rx": rx * sc * leg_thick * (fluff if is_upper else 0.96 + 0.04 * fluff),
                "rz": rz * sc * leg_thick * (fluff if is_upper else 0.96 + 0.04 * fluff),
                "squash_bot": 0.95 if i < len(pts) - 1 else 0.85,
                "t": i / (len(pts) - 1),
                "cap_ext": 0.004 * sc,
            })
        paw_bones_info[leg_key] = world_pts
        parts.append(create_loft_object(
            f"Leg_{leg_key}",
            sts,
            22,
            mats,
            lambda co, _m, sh=sock_h: _leg_vcol(co, c_pri, c_drk, sh, sc, preset),
            lambda fc, _t, _n, sh=sock_h: 2 if fc.z < sh else 0,
            col,
            subsurf_levels,
            resample_to=14,
        ))

    # --- 8. Graceful S-Curve Multi-Tail System (1, 7, 8, 9+ Bezier plush plumes) ---
    tail_chains: list[tuple[str, list[Vector]]] = []
    for ti in range(tail_count):
        if tail_count == 1:
            az_deg = 0.0
            elev_wave = 0.0
            len_mul = 1.0
            rad_mul = 1.0
        else:
            frac = (ti / (tail_count - 1)) * 2.0 - 1.0
            az_deg = frac * tail_fan
            elev_wave = (1.0 - abs(frac)) * tail_lift + (0.055 * sc if ti % 2 == 0 else -0.025 * sc)
            len_mul = 0.90 + 0.16 * (1.0 - abs(frac))
            rad_mul = 0.90 + 0.12 * (1.0 - abs(frac))
        az = math.radians(az_deg)
        dir_xy = Vector((math.sin(az), math.cos(az), 0.0))
        L = tail_len * len_mul
        # Root seated deeply inside pelvis for zero seam gap
        p0 = Vector((math.sin(az) * 0.024 * sc, 0.315 * sc, 0.425 * sc))
        # Natural fox S-curve: slight dip off rump -> plush sweep -> graceful tip curl
        p1 = p0 + dir_xy * (L * 0.30) + Vector((0.0, 0.0, tail_drop * sc + elev_wave * 0.45))
        p2 = p0 + dir_xy * (L * 0.72) + Vector((0.0, 0.0, tail_curl * 0.95 + elev_wave * 1.15))
        p3 = p0 + dir_xy * (L * 1.02) + Vector((0.0, 0.0, tail_curl * 1.35 + elev_wave * 1.50))

        n_st = 22
        sts = []
        for s_i in range(n_st):
            t = s_i / (n_st - 1)
            c = _cubic_bezier(p0, p1, p2, p3, t)
            tang = _bezier_tangent(p0, p1, p2, p3, t)
            r_vec, u_vec = _frame_from_tangent(tang)
            env = math.sin(math.pi * (t ** 0.78))
            rad = (0.028 + 0.080 * env * tail_plush * tail_belly_mul * rad_mul) * sc
            if s_i == 0:
                rad = 0.044 * sc
            elif s_i == n_st - 1:
                rad = 0.008 * sc
            sts.append({
                "center": c,
                "tangent": tang,
                "right": r_vec,
                "up": u_vec,
                "rx": rad,
                "rz": rad * 1.06,
                "scallop": tail_scallop * env * tail_plush,
                "scallop_n": 9,
                "t": t,
                "cap_ext": 0.005 * sc,
            })

        tail_name = "Tail" if tail_count == 1 else f"Tail_{ti + 1:02d}"
        tip_y_start = p0.y + (p3.y - p0.y) * (1.0 - tip_frac)
        tail_total_len = max(1e-4, (p3 - p0).length)
        p0_copy = p0.copy()
        p3_dir = (p3 - p0).normalized()

        def _tail_vcol(co: Vector, _mat_i: int, _p0=p0_copy, _dir=p3_dir, _L=tail_total_len, _tf=tip_frac) -> list[float]:
            proj = (co - _p0).dot(_dir) / _L
            blend = max(0.0, min(1.0, (proj - (1.0 - _tf - 0.10)) / 0.14))
            return _lerp_c(c_pri, c_tip, blend)

        parts.append(create_loft_object(
            tail_name,
            sts,
            24,
            mats,
            _tail_vcol,
            lambda _fc, t, _n, tf=tip_frac: 3 if t >= (1.0 - tf) else 0,
            col,
            subsurf_levels,
        ))
        bone_pts = [_cubic_bezier(p0, p1, p2, p3, k / tail_bones_per) for k in range(tail_bones_per + 1)]
        tail_chains.append((tail_name, bone_pts))

    # --- Grounding Normalization: snap global lowest mesh vertex exactly to Z = 0.0 ---
    bpy.context.view_layer.update()
    global_min_z = min(
        (obj.matrix_world @ Vector(corner)).z
        for obj in parts
        for corner in obj.bound_box
    )
    z_shift = -global_min_z
    for obj in parts:
        obj.location.z += z_shift
    bpy.context.view_layer.update()

    # --- 9. Build Armature Rig with IK Paw Controls & Configurable Tail Bone Chains ---
    arm_data = bpy.data.armatures.new("Fox_Skeleton")
    arm_obj = bpy.data.objects.new("Fox_Rig", arm_data)
    col.objects.link(arm_obj)
    bpy.context.view_layer.objects.active = arm_obj
    bpy.ops.object.mode_set(mode="EDIT")
    eb = arm_data.edit_bones

    def _add_bone(bname: str, head: Vector, tail: Vector, parent_name: str | None = None, deform: bool = True) -> bpy.types.EditBone:
        b = eb.new(bname)
        b.head = head + Vector((0.0, 0.0, z_shift))
        b.tail = tail + Vector((0.0, 0.0, z_shift))
        if (b.tail - b.head).length < 1e-4:
            b.tail = b.head + Vector((0.0, 0.02, 0.0))
        b.use_deform = deform
        if parent_name and parent_name in eb:
            b.parent = eb[parent_name]
        return b

    _add_bone("Root", Vector((0.0, 0.0, 0.0)), Vector((0.0, -0.10 * sc, 0.0)), None, False)
    _add_bone("Pelvis", Vector((0.0, 0.25 * sc, 0.43 * sc)), Vector((0.0, 0.14 * sc, 0.43 * sc)), "Root")
    _add_bone("Spine.01", Vector((0.0, 0.14 * sc, 0.43 * sc)), Vector((0.0, -0.02 * sc, 0.422 * sc)), "Pelvis")
    _add_bone("Chest", Vector((0.0, -0.02 * sc, 0.422 * sc)), Vector((0.0, -0.22 * sc, 0.425 * sc)), "Spine.01")
    _add_bone("Neck", Vector((0.0, -0.22 * sc, 0.425 * sc)), Vector((0.0, -0.39 * sc, 0.56 * sc)), "Chest")
    _add_bone("Head", Vector((0.0, -0.39 * sc, 0.56 * sc)), Vector((0.0, -0.54 * sc, 0.59 * sc)), "Neck")
    _add_bone("Jaw", Vector((0.0, -0.44 * sc, 0.56 * sc)), Vector((0.0, -0.58 * sc, 0.53 * sc)), "Head")
    _add_bone("Ear.L", Vector((-ear_spread * sc, -0.415 * sc, 0.65 * sc)), Vector((-0.095 * sc, -0.435 * sc, 0.77 * sc)), "Head")
    _add_bone("Ear.R", Vector((ear_spread * sc, -0.415 * sc, 0.65 * sc)), Vector((0.095 * sc, -0.435 * sc, 0.77 * sc)), "Head")

    ik_setup: list[tuple[str, str]] = []
    for leg_key, pts in paw_bones_info.items():
        parent = "Chest" if leg_key.startswith("F") else "Pelvis"
        _add_bone(f"Leg_{leg_key}.Upper", pts[0], pts[1], parent)
        _add_bone(f"Leg_{leg_key}.Mid", pts[1], pts[2], f"Leg_{leg_key}.Upper")
        _add_bone(f"Leg_{leg_key}.Lower", pts[2], pts[3], f"Leg_{leg_key}.Mid")
        _add_bone(f"Paw_{leg_key}", pts[3], pts[-1], f"Leg_{leg_key}.Lower")
        _add_bone(f"IK.Paw.{leg_key}", pts[3], pts[3] + Vector((0.0, -0.05 * sc, 0.0)), "Root", False)
        ik_setup.append((f"Leg_{leg_key}.Lower", f"IK.Paw.{leg_key}"))

    for t_name, bpts in tail_chains:
        prev = "Pelvis"
        prefix = "Tail" if tail_count == 1 else t_name
        for bi in range(len(bpts) - 1):
            bname = f"{prefix}.{bi + 1:02d}"
            _add_bone(bname, bpts[bi], bpts[bi + 1], prev)
            prev = bname

    bpy.ops.object.mode_set(mode="OBJECT")

    for pbone_name, target_name in ik_setup:
        pb = arm_obj.pose.bones.get(pbone_name)
        if pb:
            c = pb.constraints.new(type="IK")
            c.name = f"IK_{pbone_name}"
            c.target = arm_obj
            c.subtarget = target_name
            c.chain_count = 3

    deform_segments = [
        (b.name, b.head_local.copy(), b.tail_local.copy())
        for b in arm_data.bones
        if b.use_deform
    ]
    for obj in parts:
        obj.parent = arm_obj
        mod = obj.modifiers.new(name="Armature", type="ARMATURE")
        mod.object = arm_obj
        if obj.name.startswith("Tail"):
            prefix = "Tail." if tail_count == 1 else obj.name + "."
            cand = [s for s in deform_segments if s[0].startswith(prefix)] or deform_segments
        elif obj.name.startswith("Leg_"):
            cand = [s for s in deform_segments if obj.name in s[0] or s[0] == f"Paw_{obj.name[4:]}"]
        elif obj.name.startswith("Ear_"):
            cand = [s for s in deform_segments if s[0] == obj.name.replace("_", ".")]
        else:
            cand = [s for s in deform_segments if s[0] in ("Pelvis", "Spine.01", "Chest", "Neck", "Head", "Jaw")]
        vg_map = {n: obj.vertex_groups.new(name=n) for n, _, _ in cand}
        for v in obj.data.vertices:
            wp = obj.matrix_world @ v.co
            best = []
            for bn, h, t in cand:
                ht = t - h
                l2 = ht.length_squared
                proj = 0.0 if l2 < 1e-8 else max(0.0, min(1.0, (wp - h).dot(ht) / l2))
                d = (wp - (h + ht * proj)).length
                best.append((d, bn))
            best.sort(key=lambda x: x[0])
            top = best[:2]
            invs = [(1.0 / max(1e-4, d * d), bn) for d, bn in top]
            s = sum(w for w, _ in invs)
            for w, bn in invs:
                vg_map[bn].add([v.index], w / s, "REPLACE")

    return {"parts": parts, "armature": arm_obj, "tail_count": tail_count, "tail_bones_per": tail_bones_per}, arm_obj


def _bbox_world(obj: bpy.types.Object) -> tuple[Vector, Vector]:
    cs = [obj.matrix_world @ Vector(c) for c in obj.bound_box]
    return (
        Vector((min(c.x for c in cs), min(c.y for c in cs), min(c.z for c in cs))),
        Vector((max(c.x for c in cs), max(c.y for c in cs), max(c.z for c in cs))),
    )


def _aabb_overlaps(a: tuple[Vector, Vector], b: tuple[Vector, Vector], tol: float = 0.01) -> bool:
    return all(a[0][i] <= b[1][i] + tol and a[1][i] >= b[0][i] - tol for i in range(3))


def evaluate_fox(info: dict[str, Any]) -> dict[str, Any]:
    parts: list[bpy.types.Object] = info["parts"]
    arm: bpy.types.Object = info["armature"]
    deps = bpy.context.evaluated_depsgraph_get()
    total_base_verts = 0
    total_eval_verts = 0
    total_faces = 0
    total_quads = 0
    non_manifold = 0
    boundary = 0
    g_min = Vector((1e9, 1e9, 1e9))
    g_max = Vector((-1e9, -1e9, -1e9))
    bboxes: dict[str, tuple[Vector, Vector]] = {}

    for obj in parts:
        me = obj.data
        total_base_verts += len(me.vertices)
        total_faces += len(me.polygons)
        total_quads += sum(1 for p in me.polygons if len(p.vertices) == 4)
        eo = obj.evaluated_get(deps)
        eme = eo.to_mesh()
        total_eval_verts += len(eme.vertices)
        eo.to_mesh_clear()
        bm = bmesh.new()
        bm.from_mesh(me)
        for e in bm.edges:
            if e.is_boundary:
                boundary += 1
            elif not e.is_manifold:
                non_manifold += 1
        bm.free()
        bb = _bbox_world(obj)
        bboxes[obj.name] = bb
        for i in range(3):
            g_min[i] = min(g_min[i], bb[0][i])
            g_max[i] = max(g_max[i], bb[1][i])

    torso_bb = bboxes["Body_Torso"]
    head_bb = bboxes["Head"]
    disconnected: list[str] = []
    for name, bb in bboxes.items():
        if name == "Body_Torso":
            continue
        if name in ("Muzzle", "Nose", "Ear_L", "Ear_R", "Eye_L", "Eye_R", "EyeRim_L", "EyeRim_R"):
            parent_bb = bboxes["Muzzle"] if name == "Nose" else head_bb
        else:
            parent_bb = torso_bb
        if not _aabb_overlaps(bb, parent_bb, tol=0.015):
            disconnected.append(name)

    paw_z_min = {k: round(bboxes[k][0].z, 4) for k in ("Leg_FL", "Leg_FR", "Leg_BL", "Leg_BR")}
    ground_err = max(abs(v) for v in paw_z_min.values())

    sym_err = 0.0
    for l_name, r_name in (("Ear_L", "Ear_R"), ("Eye_L", "Eye_R"), ("EyeRim_L", "EyeRim_R"), ("Leg_FL", "Leg_FR"), ("Leg_BL", "Leg_BR")):
        lc = 0.5 * (bboxes[l_name][0] + bboxes[l_name][1])
        rc = 0.5 * (bboxes[r_name][0] + bboxes[r_name][1])
        sym_err = max(sym_err, abs(lc.x + rc.x), abs(lc.y - rc.y), abs(lc.z - rc.z))

    bone_count = len(arm.data.bones)
    tail_bones = [b.name for b in arm.data.bones if b.name.lower().startswith("tail")]
    ik_count = sum(1 for pb in arm.pose.bones for c in pb.constraints if c.type == "IK")
    dims = g_max - g_min
    score = 100.0
    if non_manifold > 0:
        score -= 25.0
    if boundary > 0:
        score -= 10.0
    if disconnected:
        score -= 20.0 * len(disconnected)
    if ground_err > 0.01:
        score -= 15.0
    if sym_err > 0.005:
        score -= 10.0
    if ik_count < 4:
        score -= 10.0
    expected_tb = info["tail_count"] * info["tail_bones_per"]
    if len(tail_bones) != expected_tb:
        score -= 15.0

    return {
        "total_vertices": total_base_verts,
        "total_evaluated_vertices": total_eval_verts,
        "total_faces": total_faces,
        "quad_ratio": round(total_quads / max(1, total_faces), 4),
        "non_manifold_edges": non_manifold,
        "boundary_edges": boundary,
        "part_count": len(parts),
        "tail_count": info["tail_count"],
        "tail_bone_count": len(tail_bones),
        "expected_tail_bones": expected_tb,
        "bone_count": bone_count,
        "ik_constraint_count": ik_count,
        "dimensions_xyz": [round(dims.x, 4), round(dims.y, 4), round(dims.z, 4)],
        "bbox_min_z": round(g_min.z, 4),
        "paw_z_min": paw_z_min,
        "grounding_error_m": round(ground_err, 4),
        "symmetry_error_m": round(sym_err, 5),
        "disconnected_parts": disconnected,
        "quality_score": round(max(0.0, score), 1),
        "passed": non_manifold == 0 and boundary == 0 and not disconnected and ground_err <= 0.01 and sym_err <= 0.005 and len(tail_bones) == expected_tb and ik_count == 4,
    }


def render_views(out_dir: Path, res_x: int, res_y: int) -> list[str]:
    scene = bpy.context.scene
    scene.render.engine = "BLENDER_WORKBENCH"
    scene.display.shading.light = "STUDIO"
    scene.display.shading.color_type = "VERTEX"
    scene.display.shading.show_cavity = True
    scene.display.shading.cavity_type = "BOTH"
    scene.render.resolution_x = res_x
    scene.render.resolution_y = res_y
    scene.render.resolution_percentage = 100
    scene.render.image_settings.file_format = "PNG"
    world = bpy.data.worlds.new("Studio")
    scene.world = world
    world.color = (0.91, 0.92, 0.95)

    meshes = [o for o in scene.objects if o.type == "MESH"]
    mn = Vector((1e9, 1e9, 1e9))
    mx = Vector((-1e9, -1e9, -1e9))
    for o in meshes:
        a, b = _bbox_world(o)
        for i in range(3):
            mn[i] = min(mn[i], a[i])
            mx[i] = max(mx[i], b[i])
    center = 0.5 * (mn + mx)
    span = max((mx - mn).length, 0.9)
    dist = span * 1.75

    cam_data = bpy.data.cameras.new("Cam")
    cam_data.lens = 50.0
    cam = bpy.data.objects.new("Cam", cam_data)
    scene.collection.objects.link(cam)
    scene.camera = cam

    views = {
        "front": center + Vector((0.0, -dist, 0.08 * span)),
        "side": center + Vector((dist, 0.0, 0.05 * span)),
        "back": center + Vector((0.0, dist, 0.16 * span)),
        "top": center + Vector((0.0, 0.02, dist * 1.25)),
        "perspective": center + Vector((dist * 0.72, -dist * 0.72, dist * 0.42)),
    }
    renders_dir = out_dir / "renders"
    renders_dir.mkdir(parents=True, exist_ok=True)
    saved = []
    for vname, loc in views.items():
        cam.location = loc
        direction = center - loc
        if vname == "top":
            cam.rotation_euler = direction.to_track_quat("-Z", "X").to_euler()
        else:
            cam.rotation_euler = direction.to_track_quat("-Z", "Y").to_euler()
        fp = renders_dir / f"{vname}.png"
        scene.render.filepath = str(fp)
        bpy.ops.render.render(write_still=True)
        saved.append(str(fp))
    return saved


def main() -> int:
    args = _parse_args()
    preset = json.loads(Path(args.preset).resolve().read_text(encoding="utf-8"))
    if args.overrides:
        preset.update(json.loads(args.overrides))
    out_dir = Path(args.out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    info, _arm = build_fox(preset, subsurf_levels=args.subsurf)
    metrics = evaluate_fox(info)
    metrics["variant"] = preset.get("variant", "custom")
    metrics["name"] = preset.get("name", "Fox")
    metrics["blender_version"] = bpy.app.version_string

    blend_path = out_dir / f"{preset.get('variant', 'fox')}.blend"
    bpy.ops.wm.save_as_mainfile(filepath=str(blend_path))

    renders: list[str] = []
    if not args.skip_render:
        renders = render_views(out_dir, args.res_x, args.res_y)
    metrics["blend_path"] = str(blend_path)
    metrics["renders"] = renders

    (out_dir / "metrics.json").write_text(json.dumps(metrics, indent=2, ensure_ascii=False), encoding="utf-8")
    print("NINE_FOX_RESULT=" + json.dumps(metrics, ensure_ascii=False))
    return 0 if metrics["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
