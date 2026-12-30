#!/usr/bin/env python3
"""Clean-room mesh inspection wrapper around trimesh (MIT, BSD-3-Clause deps).

No code is copied from trimesh; this script only calls its public API and
emits a JSON report. Used by NINE-Agent to verify exported GLB/STL/OBJ
meshes (watertight / manifold / volume / bounds / degenerate faces) without
depending on Blender's geometry validation.

Usage:
    python scripts/trimesh_inspect.py <mesh-file> [--json-out <path>]

Exit code 0 = report produced (even if the mesh has issues; issues are
reported in the JSON). Exit code 2 = input missing / unloadable.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any


def _mesh_report(mesh: Any, name: str) -> dict[str, Any]:
    """Summarize a single trimesh.Trimesh instance.

    Works on a copy with duplicate vertices merged first: GLB exports from
    Blender often carry split vertices (per-face normals/UVs), which would
    otherwise make every mesh look non-watertight even when the geometry
    itself is closed.
    """
    mesh = mesh.copy()
    try:
        # merge_tex/merge_normals must be False: GLB exports carry per-face
        # UV/normal splits, and the default (True) would keep pole vertices
        # duplicated and report every closed mesh as non-watertight.
        mesh.merge_vertices(merge_tex=False, merge_normals=False)
    except Exception:
        pass
    try:
        bounds = mesh.bounds.tolist() if mesh.bounds is not None else None
    except Exception:
        bounds = None
    try:
        extents = mesh.extents.tolist() if mesh.extents is not None else None
    except Exception:
        extents = None
    try:
        volume = float(mesh.volume) if mesh.is_watertight else None
    except Exception:
        volume = None
    # Degenerate faces: zero-area triangles (cross product norm ~ 0).
    try:
        import numpy as np

        tris = mesh.triangles
        if len(tris):
            cross = np.cross(tris[:, 1] - tris[:, 0], tris[:, 2] - tris[:, 0])
            degenerate = int((np.linalg.norm(cross, axis=1) < 1e-12).sum())
        else:
            degenerate = 0
    except Exception:
        degenerate = None
    try:
        components = int(len(mesh.split(only_watertight=False)))
    except Exception:
        components = None
    return {
        "name": name,
        "vertices": int(len(mesh.vertices)),
        "faces": int(len(mesh.faces)),
        "edges": int(len(mesh.edges_unique)) if hasattr(mesh, "edges_unique") else None,
        "watertight": bool(mesh.is_watertight),
        "winding_consistent": bool(mesh.is_winding_consistent),
        "volume": volume,
        "euler_number": int(mesh.euler_number),
        "bounds": bounds,
        "extents": extents,
        "degenerate_faces": degenerate,
        "components": components,
    }


def inspect(path: Path) -> dict[str, Any]:
    import trimesh

    loaded = trimesh.load(str(path), force="scene")
    meshes: list[dict[str, Any]] = []
    if isinstance(loaded, trimesh.Scene):
        for name, geom in loaded.geometry.items():
            if isinstance(geom, trimesh.Trimesh):
                meshes.append(_mesh_report(geom, name))
    elif isinstance(loaded, trimesh.Trimesh):
        meshes.append(_mesh_report(loaded, path.stem))
    else:
        raise ValueError(f"unsupported loaded type: {type(loaded).__name__}")
    all_clean = bool(meshes) and all(
        m["watertight"] and m["winding_consistent"] and (m["degenerate_faces"] or 0) == 0
        for m in meshes
    )
    return {
        "ok": True,
        "path": str(path),
        "mesh_count": len(meshes),
        "all_clean": all_clean,
        "meshes": meshes,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Inspect a mesh with trimesh (MIT).")
    parser.add_argument("path", help="GLB / STL / OBJ / PLY mesh file")
    parser.add_argument("--json-out", default=None, help="Optional path to write the JSON report")
    args = parser.parse_args(argv)

    path = Path(args.path)
    if not path.is_file():
        print(json.dumps({"ok": False, "error": f"file not found: {path}"}))
        return 2
    try:
        report = inspect(path)
    except Exception as exc:  # noqa: BLE001 - report load failures as JSON, not a traceback
        print(json.dumps({"ok": False, "error": f"{type(exc).__name__}: {exc}"}))
        return 2
    text = json.dumps(report, indent=2, ensure_ascii=False)
    if args.json_out:
        Path(args.json_out).write_text(text, encoding="utf-8")
    print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
