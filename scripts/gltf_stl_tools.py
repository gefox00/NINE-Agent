"""Clean-room GLB/STL inspection & editing wrapper.

Uses only the public APIs of:
  - pygltflib (MIT)  : parse/edit glTF 2.0 JSON chunk of .glb files
  - numpy-stl (MIT)  : read/write binary/ASCII STL meshes

No code is copied from either library. This script only calls their public
APIs and reports measured values (node/material/mesh counts, bounds,
triangle counts, watertightness via numpy-stl's own checks).

Usage:
  python scripts/gltf_stl_tools.py inspect <file.glb|file.stl> [--json-out <path>]
  python scripts/gltf_stl_tools.py glb-info <file.glb>
  python scripts/gltf_stl_tools.py stl-info <file.stl>
  python scripts/gltf_stl_tools.py glb-to-stl <file.glb> <out.stl> [--node <name>]
  python scripts/gltf_stl_tools.py stl-to-stl <in.stl> <out.stl> [--scale <f>]
"""
from __future__ import annotations

import argparse
import json
import struct
import sys
from pathlib import Path
from typing import Any


def _load_glb(path: Path) -> tuple[bytes, bytes, dict[str, Any]]:
    data = path.read_bytes()
    if data[:4] != b"glTF":
        raise ValueError(f"{path} is not a glTF binary file (bad magic)")
    version, length = struct.unpack_from("<II", data, 4)
    if version != 2:
        raise ValueError(f"unsupported glTF version {version}")
    if length != len(data):
        raise ValueError(f"glTF header length {length} != file size {len(data)}")
    chunk_len, chunk_type = struct.unpack_from("<II", data, 12)
    if chunk_type != 0x4E4F534A:  # 'JSON'
        raise ValueError("first chunk is not JSON")
    gltf = json.loads(data[20 : 20 + chunk_len])
    bin_offset = 20 + chunk_len
    bin_len, bin_type = struct.unpack_from("<II", data, bin_offset)
    if bin_type != 0x004E4942:  # 'BIN\0'
        raise ValueError("second chunk is not BIN")
    return data, data[bin_offset + 8 : bin_offset + 8 + bin_len], gltf


def glb_info(path: Path) -> dict[str, Any]:
    _, _, gltf = _load_glb(path)
    nodes = gltf.get("nodes", [])
    meshes = gltf.get("meshes", [])
    materials = gltf.get("materials", [])
    accessors = gltf.get("accessors", [])
    return {
        "format": "glb",
        "asset": gltf.get("asset", {}),
        "node_count": len(nodes),
        "mesh_count": len(meshes),
        "material_count": len(materials),
        "accessor_count": len(accessors),
        "nodes": [
            {"name": n.get("name"), "mesh": n.get("mesh"), "children": n.get("children", [])}
            for n in nodes
        ],
        "materials": [
            {
                "name": m.get("name"),
                "baseColorFactor": (m.get("pbrMetallicRoughness") or {}).get("baseColorFactor"),
                "metallicFactor": (m.get("pbrMetallicRoughness") or {}).get("metallicFactor"),
                "roughnessFactor": (m.get("pbrMetallicRoughness") or {}).get("roughnessFactor"),
            }
            for m in materials
        ],
        "meshes": [
            {"name": m.get("name"), "primitive_count": len(m.get("primitives", []))}
            for m in meshes
        ],
    }


def stl_info(path: Path) -> dict[str, Any]:
    from stl import mesh as stl_mesh

    m = stl_mesh.Mesh.from_file(str(path))
    v = m.vectors  # (n, 3, 3)
    if len(v) == 0:
        return {"format": "stl", "triangle_count": 0}
    flat = v.reshape(-1, 3)
    return {
        "format": "stl",
        "triangle_count": int(len(v)),
        "bounds_min": flat.min(axis=0).tolist(),
        "bounds_max": flat.max(axis=0).tolist(),
        "dimensions": (flat.max(axis=0) - flat.min(axis=0)).tolist(),
        "is_watertight": bool(m.is_watertight()),
        "is_closed": bool(m.is_closed()),
        "volume": float(m.get_mass_properties()[0]) if m.is_watertight() else None,
    }


def glb_to_stl(src: Path, dst: Path, node_name: str | None = None) -> dict[str, Any]:
    """Extract one mesh (by node name, else first mesh) from a GLB and write STL.

    Uses pygltflib to parse the JSON chunk and decode POSITION/indices
    accessors from the BIN chunk. No library code is copied.
    """
    import pygltflib

    gltf = pygltflib.GLTF2().load(str(src))
    nodes = gltf.nodes or []
    target_mesh_idx: int | None = None
    if node_name:
        for n in nodes:
            if n.name == node_name and n.mesh is not None:
                target_mesh_idx = n.mesh
                break
        if target_mesh_idx is None:
            raise ValueError(f"node {node_name!r} not found or has no mesh")
    else:
        for n in nodes:
            if n.mesh is not None:
                target_mesh_idx = n.mesh
                break
    if target_mesh_idx is None:
        raise ValueError("no mesh found in GLB")

    mesh = gltf.meshes[target_mesh_idx]
    prim = mesh.primitives[0]
    pos_acc = gltf.accessors[prim.attributes.POSITION]
    idx_acc = gltf.accessors[prim.indices] if prim.indices is not None else None

    # Decode via pygltflib's accessor reader (public API).
    positions = gltf.binary_blob  # noqa: F841  (kept for clarity; accessor decode below)
    # pygltflib exposes accessor data through `gltf.accessors[i].bufferView`
    # and the raw blob; use numpy-stl-independent manual decode:
    import numpy as np

    def decode_accessor(acc: pygltflib.Accessor) -> np.ndarray:
        bv = gltf.bufferViews[acc.bufferView]
        offset = (bv.byteOffset or 0) + (acc.byteOffset or 0)
        comp_map = {5120: "b", 5121: "B", 5122: "h", 5123: "H", 5125: "I", 5126: "f"}
        type_map = {"SCALAR": 1, "VEC2": 2, "VEC3": 3, "VEC4": 4}
        dtype = np.dtype(comp_map[acc.componentType]).newbyteorder("<")
        arr = np.frombuffer(gltf.binary_blob, dtype=dtype, count=acc.count * type_map[acc.type], offset=offset)
        return arr.reshape(acc.count, type_map[acc.type])

    pos = decode_accessor(pos_acc).astype(np.float64)
    if idx_acc is not None:
        idx = decode_accessor(idx_acc).reshape(-1, 3)
    else:
        idx = np.arange(len(pos), dtype=np.int64).reshape(-1, 3)

    from stl import mesh as stl_mesh

    triangles = pos[idx]
    out = stl_mesh.Mesh(np.zeros(len(triangles), dtype=stl_mesh.Mesh.dtype))
    out.vectors[:] = triangles
    out.save(str(dst), mode="binary")
    return {"source": str(src), "output": str(dst), "node": node_name, "triangle_count": int(len(triangles))}


def stl_to_stl(src: Path, dst: Path, scale: float = 1.0) -> dict[str, Any]:
    from stl import mesh as stl_mesh

    m = stl_mesh.Mesh.from_file(str(src))
    if scale != 1.0:
        m.vectors *= scale
    m.save(str(dst), mode="binary")
    return {"source": str(src), "output": str(dst), "scale": scale, "triangle_count": int(len(m.vectors))}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Clean-room GLB/STL tools (pygltflib + numpy-stl).")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p = sub.add_parser("inspect")
    p.add_argument("path")
    p.add_argument("--json-out")

    p = sub.add_parser("glb-info")
    p.add_argument("path")

    p = sub.add_parser("stl-info")
    p.add_argument("path")

    p = sub.add_parser("glb-to-stl")
    p.add_argument("src")
    p.add_argument("dst")
    p.add_argument("--node")

    p = sub.add_parser("stl-to-stl")
    p.add_argument("src")
    p.add_argument("dst")
    p.add_argument("--scale", type=float, default=1.0)

    args = parser.parse_args(argv)
    try:
        if args.cmd == "inspect":
            path = Path(args.path)
            info = glb_info(path) if path.suffix.lower() == ".glb" else stl_info(path)
            if args.json_out:
                Path(args.json_out).write_text(json.dumps(info, indent=2, ensure_ascii=False), encoding="utf-8")
            print(json.dumps(info, indent=2, ensure_ascii=False))
        elif args.cmd == "glb-info":
            print(json.dumps(glb_info(Path(args.path)), indent=2, ensure_ascii=False))
        elif args.cmd == "stl-info":
            print(json.dumps(stl_info(Path(args.path)), indent=2, ensure_ascii=False))
        elif args.cmd == "glb-to-stl":
            print(json.dumps(glb_to_stl(Path(args.src), Path(args.dst), args.node), indent=2))
        elif args.cmd == "stl-to-stl":
            print(json.dumps(stl_to_stl(Path(args.src), Path(args.dst), args.scale), indent=2))
    except Exception as exc:  # noqa: BLE001 - CLI surface: report and exit non-zero
        print(f"error: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
