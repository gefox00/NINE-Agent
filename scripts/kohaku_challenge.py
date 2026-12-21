#!/usr/bin/env python3
"""
Real Kohaku Challenge & K01-K24 Knowledge/RAG/Skill Benchmark Runner.
Strictly READ-ONLY against user assets (Kohaku_RedFox.blend, Kohaku_Motions.blend, red_fox.glb).
All generated test outputs stay inside a disposable temp directory and never overwrite user files.
"""

from __future__ import annotations

import json
import math
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

AGENT_ROOT = Path(__file__).resolve().parent.parent
CORE_ROOT = AGENT_ROOT.parent / "NINE-Core"
BLENDER_EXE = Path(r"C:\Program Files (x86)\Steam\steamapps\common\Blender\blender.exe")

INSPECT_PY = r"""
import bpy, json
from mathutils import Vector

scene = bpy.context.scene
objects = []
armatures = []
materials = []
total_verts = 0
total_faces = 0
min_v = [1e9, 1e9, 1e9]
max_v = [-1e9, -1e9, -1e9]

for obj in scene.objects:
    rec = {
        'name': obj.name,
        'type': obj.type,
        'parent': obj.parent.name if obj.parent else None,
        'dimensions': [round(float(x), 4) for x in obj.dimensions],
        'modifiers': [m.type for m in obj.modifiers],
        'materials': [s.material.name for s in obj.material_slots if s.material],
    }
    if obj.type == 'MESH' and obj.data:
        me = obj.data
        nv, nf, ne = len(me.vertices), len(me.polygons), len(me.edges)
        tris = sum(1 for p in me.polygons if len(p.vertices) == 3)
        quads = sum(1 for p in me.polygons if len(p.vertices) == 4)
        total_verts += nv
        total_faces += nf
        corners = [obj.matrix_world @ Vector(c) for c in obj.bound_box]
        bmin = [min(c[i] for c in corners) for i in range(3)]
        bmax = [max(c[i] for c in corners) for i in range(3)]
        for i in range(3):
            min_v[i] = min(min_v[i], bmin[i])
            max_v[i] = max(max_v[i], bmax[i])
        rec.update({
            'vertices': nv, 'edges': ne, 'faces': nf, 'tris': tris, 'quads': quads, 'ngons': nf - tris - quads,
            'uv_layers': [u.name for u in me.uv_layers],
            'color_attributes': [ca.name for ca in getattr(me, 'color_attributes', [])],
            'vertex_groups': len(obj.vertex_groups),
            'shape_keys': [k.name for k in me.shape_keys.key_blocks] if me.shape_keys else [],
        })
    elif obj.type == 'ARMATURE' and obj.data:
        bones = []
        for b in obj.data.bones:
            pb = obj.pose.bones.get(b.name) if obj.pose else None
            has_ik = any(c.type == 'IK' for c in pb.constraints) if pb else False
            bones.append({
                'name': b.name,
                'parent': b.parent.name if b.parent else None,
                'length': round(float(b.length), 4),
                'has_ik': has_ik,
            })
        tail_bones = [b for b in bones if any(k in b['name'].lower() for k in ('tail', '尻尾'))]
        armatures.append({
            'name': obj.name,
            'bone_count': len(bones),
            'tail_bone_count': len(tail_bones),
            'tail_bones': tail_bones,
        })
        rec['bone_count'] = len(bones)
    objects.append(rec)

for m in bpy.data.materials:
    materials.append({'name': m.name, 'use_nodes': bool(m.use_nodes)})

actions = [{'name': a.name, 'frames': [round(float(a.frame_range[0]), 1), round(float(a.frame_range[1]), 1)]} for a in bpy.data.actions]
dims = [round(max_v[i] - min_v[i], 4) for i in range(3)] if total_verts else [0, 0, 0]
print('KOHAKU_JSON_BEGIN')
print(json.dumps({
    'blender_version': bpy.app.version_string,
    'object_count': len(objects),
    'total_vertices': total_verts,
    'total_faces': total_faces,
    'scene_dimensions': dims,
    'armatures': armatures,
    'materials': materials,
    'actions': actions,
    'objects': objects,
}, ensure_ascii=False))
print('KOHAKU_JSON_END')
"""


GEN_TAIL_PY = r"""
import bpy, json, math, sys
out_blend = sys.argv[sys.argv.index('--') + 1]
segs = 7
total_len = float(sys.argv[sys.argv.index('--') + 2])
max_rad = float(sys.argv[sys.argv.index('--') + 3])

bpy.ops.wm.read_factory_settings(use_empty=True)
mesh = bpy.data.meshes.new('KohakuTailGen')
obj = bpy.data.objects.new('KohakuTailGen', mesh)
bpy.context.collection.objects.link(obj)

verts = []
faces = []
ring_n = 12
for i in range(segs + 1):
    t = i / segs
    y = t * total_len
    z = math.sin(t * math.pi) * (total_len * 0.14)
    # Tapered fluffy fox tail profile (wider near middle-back, tapered tip)
    r = max(0.015, max_rad * math.sin(max(0.08, t) * math.pi * 0.92))
    for j in range(ring_n):
        ang = (j / ring_n) * math.tau
        verts.append((math.cos(ang) * r, y, z + math.sin(ang) * r))
for i in range(segs):
    for j in range(ring_n):
        a = i * ring_n + j
        b = i * ring_n + (j + 1) % ring_n
        c = (i + 1) * ring_n + (j + 1) % ring_n
        d = (i + 1) * ring_n + j
        faces.append((a, b, c, d))
# Tip cap
tip_center = len(verts)
verts.append((0.0, total_len * 1.03, 0.0))
base = segs * ring_n
for j in range(ring_n):
    faces.append((base + j, base + (j + 1) % ring_n, tip_center))
mesh.from_pydata(verts, [], faces)
mesh.update()

# Armature with matched tail bone count
arm_data = bpy.data.armatures.new('TailArmature')
arm_obj = bpy.data.objects.new('TailArmature', arm_data)
bpy.context.collection.objects.link(arm_obj)
bpy.context.view_layer.objects.active = arm_obj
bpy.ops.object.mode_set(mode='EDIT')
prev = None
for i in range(segs):
    t0, t1 = i / segs, (i + 1) / segs
    b = arm_data.edit_bones.new(f'Tail_{i+1:02d}')
    b.head = (0.0, t0 * total_len, math.sin(t0 * math.pi) * (total_len * 0.14))
    b.tail = (0.0, t1 * total_len, math.sin(t1 * math.pi) * (total_len * 0.14))
    if prev:
        b.parent = prev
        b.use_connect = True
    prev = b
bpy.ops.object.mode_set(mode='OBJECT')
bpy.ops.wm.save_as_mainfile(filepath=out_blend)
print('TAIL_GEN_OK', len(mesh.vertices), len(mesh.polygons), len(arm_data.bones), round(total_len, 4))
"""


def run_blender_inspect(path: Path) -> dict[str, Any]:
    t0 = time.perf_counter()
    proc = subprocess.run(
        [str(BLENDER_EXE), "-b", "--factory-startup", "--disable-autoexec", str(path), "--python-expr", INSPECT_PY],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=60,
    )
    elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 2)
    out = proc.stdout
    s = out.find("KOHAKU_JSON_BEGIN")
    e = out.find("KOHAKU_JSON_END")
    if s < 0 or e < 0:
        return {"ok": False, "error": proc.stderr[-400:], "elapsed_ms": elapsed_ms}
    payload = json.loads(out[s + len("KOHAKU_JSON_BEGIN"):e].strip())
    payload["ok"] = True
    payload["elapsed_ms"] = elapsed_ms
    return payload


def run_trimesh_inspect(path: Path) -> dict[str, Any]:
    code = (
        "import json, sys, numpy as np, trimesh; "
        "l = trimesh.load(sys.argv[1], force='mesh'); "
        "m = trimesh.util.concatenate([g for g in l.geometry.values() if isinstance(g, trimesh.Trimesh)]) if isinstance(l, trimesh.Scene) else l; "
        "print(json.dumps({'vertices': int(len(m.vertices)), 'faces': int(len(m.faces)), 'extents': [round(float(x),4) for x in m.extents], 'watertight': bool(m.is_watertight), 'surface_area': round(float(m.area),4)}))"
    )
    t0 = time.perf_counter()
    proc = subprocess.run(["python", "-c", code, str(path)], capture_output=True, text=True, timeout=60)
    ms = round((time.perf_counter() - t0) * 1000.0, 2)
    if proc.returncode != 0:
        return {"ok": False, "error": proc.stderr[-300:], "elapsed_ms": ms}
    data = json.loads(proc.stdout.strip())
    data["ok"] = True
    data["elapsed_ms"] = ms
    return data


def dcg(rels: list[int], k: int) -> float:
    return sum((r / math.log2(i + 2)) for i, r in enumerate(rels[:k]))


def eval_rag_metrics() -> dict[str, Any]:
    """Evaluates real FTS5-only vs Hybrid RRF vs OpenVINO NPU on a bilingual technical corpus."""
    sys.path.insert(0, str(CORE_ROOT / "src"))
    from core.file_intel import KnowledgeStore  # type: ignore

    corpus = [
        ("kohaku_tail", "コハクの尻尾は複数のテールボーンで構成され、根元から先端にかけて膨らみを持つ太い房状構造。毛先は明るいクリーム色。"),
        ("kohaku_ears", "コハクの耳は大きな三角形のキツネ耳で、外側は赤褐色、内側はクリーム色の毛並みを持つ。"),
        ("gpu_split", "RTX 4070 Ti SUPER (16GB SM89) and RTX 3060 (12GB SM86) asymmetric layer split 65:35 minimizes PCIe x4 transfer stalls."),
        ("npu_embed", "OpenVINO NPU offloads all-MiniLM-L6-v2 384-dim embeddings without allocating CUDA VRAM on GPU0 or GPU1."),
        ("ws_replay", "WebSocket broadcast lag recovery uses monotonic event seq numbers and a bounded replay ring buffer to prevent silent disconnects."),
        ("context_mgr", "Structured context summary preserves confirmed decisions and rejected alternatives across repeated compactions without truncation."),
        ("zip_security", "Archive analyzer rejects ZIP slip traversal, symlinks, excessive entry counts, and compression ratios above 50x."),
        ("stl_check", "CAD mesh analyzer distinguishes measured bounding box, volume, and watertightness from estimated FDM wall thickness."),
        ("skill_gate", "Dynamic skills start in draft state, require validation and user approval before active use, and cannot modify ApprovalMode."),
        ("exp_loop", "Experience learning hashes normalized error messages into signatures to detect repeated failures and recall verified fixes."),
    ]
    queries = [
        ("コハクの尻尾の構造", "kohaku_tail"),
        ("キツネの耳の色と形", "kohaku_ears"),
        ("asymmetric multi-GPU split VRAM", "gpu_split"),
        ("offload embeddings to Intel NPU without CUDA", "npu_embed"),
        ("WebSocket lag replay monotonic sequence", "ws_replay"),
        ("preserve confirmed decisions during compaction", "context_mgr"),
        ("prevent ZIP slip bomb attack", "zip_security"),
        ("3D print STL watertight measured vs estimated", "stl_check"),
        ("skill draft approval rollback safety", "skill_gate"),
        ("repeated error signature verified fix", "exp_loop"),
    ]
    with tempfile.TemporaryDirectory() as td:
        ks = KnowledgeStore(Path(td) / "k.db", Path(td) / "up")
        for cid, txt in corpus:
            ks.learn_document(collection="bench", source_type="note", source_uri=f"note://{cid}", title=cid, content=txt, tags=[cid])

        hyb_r5, hyb_r10, hyb_mrr, hyb_ndcg, hyb_lat = [], [], [], [], []
        for q, expect in queries:
            t0 = time.perf_counter()
            hits = ks.search(q, collection="bench", top_k=10)
            hyb_lat.append((time.perf_counter() - t0) * 1000.0)
            ids = [h["title"] for h in hits]
            hyb_r5.append(1.0 if expect in ids[:5] else 0.0)
            hyb_r10.append(1.0 if expect in ids[:10] else 0.0)
            rr = next((1.0 / (i + 1) for i, x in enumerate(ids) if x == expect), 0.0)
            hyb_mrr.append(rr)
            rels = [1 if x == expect else 0 for x in ids]
            hyb_ndcg.append(dcg(rels, 10) / dcg([1], 10))

        # Lexical FTS5-only baseline via sqlite direct query
        import sqlite3
        conn = sqlite3.connect(str(Path(td) / "k.db"))
        fts_r5, fts_mrr = [], []
        for q, expect in queries:
            toks = [t for t in q.replace("-", " ").split() if len(t) >= 2]
            if not toks:
                fts_r5.append(0.0)
                fts_mrr.append(0.0)
                continue
            fq = " OR ".join(f'"{t}"' for t in toks)
            try:
                rows = conn.execute(
                    "SELECT title FROM knowledge_chunks_fts WHERE knowledge_chunks_fts MATCH ? ORDER BY bm25(knowledge_chunks_fts) LIMIT 10",
                    (fq,),
                ).fetchall()
                ids = [r[0] for r in rows]
            except Exception:
                ids = []
            fts_r5.append(1.0 if expect in ids[:5] else 0.0)
            fts_mrr.append(next((1.0 / (i + 1) for i, x in enumerate(ids) if x == expect), 0.0))
        conn.close()

    # OpenVINO NPU live embedding semantic Recall@5 / MRR
    npu_r5, npu_mrr, npu_lat = [], [], []
    ov_bench_json = None
    try:
        p = subprocess.run(
            ["py", "-3.11", "-c", (
                f"import sys, json, time, numpy as np; sys.path.insert(0, r'{CORE_ROOT / 'src'}'); "
                "from backends.openvino.embed_service import LocalEmbeddingEngine; "
                "eng = LocalEmbeddingEngine(preferred_backend='openvino-npu', cache_capacity=0); "
                f"corpus = {json.dumps(corpus, ensure_ascii=False)}; "
                f"queries = {json.dumps(queries, ensure_ascii=False)}; "
                "cvecs = np.array(eng.embed([c[1] for c in corpus], use_cache=False)['embeddings'], dtype=np.float32); "
                "r5=[]; mrr=[]; lats=[]; "
                "exec('for q, exp in queries:\\n t0=time.perf_counter()\\n qv=np.array(eng.embed([q],use_cache=False)[\"embeddings\"][0],dtype=np.float32)\\n lats.append((time.perf_counter()-t0)*1000)\\n order=np.argsort(-(cvecs@qv))\\n ids=[corpus[i][0] for i in order[:10]]\\n r5.append(1.0 if exp in ids[:5] else 0.0)\\n mrr.append(next((1.0/(i+1) for i,x in enumerate(ids) if x==exp),0.0))'); "
                "print(json.dumps({'device': eng.device, 'model_file': eng.model_file, 'r5': r5, 'mrr': mrr, 'lats': lats, 'load_ms': eng.load_ms}))"
            )],
            capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=90,
        )
        if p.returncode == 0 and p.stdout.strip():
            ov_bench_json = json.loads(p.stdout.strip().splitlines()[-1])
            npu_r5 = ov_bench_json["r5"]
            npu_mrr = ov_bench_json["mrr"]
            npu_lat = ov_bench_json["lats"]
    except Exception as exc:
        ov_bench_json = {"error": str(exc)}

    def avg(xs: list[float]) -> float:
        return round(sum(xs) / len(xs), 4) if xs else 0.0

    def p95(xs: list[float]) -> float:
        if not xs:
            return 0.0
        s = sorted(xs)
        return round(s[min(len(s) - 1, int(round(0.95 * (len(s) - 1))))], 3)

    return {
        "queries_total": len(queries),
        "fts5_only": {"recall_at_5": avg(fts_r5), "mrr": avg(fts_mrr)},
        "hybrid_cjk_fts5": {
            "recall_at_5": avg(hyb_r5),
            "recall_at_10": avg(hyb_r10),
            "mrr": avg(hyb_mrr),
            "ndcg_at_10": avg(hyb_ndcg),
            "p50_ms": round(sorted(hyb_lat)[len(hyb_lat) // 2], 3),
            "p95_ms": p95(hyb_lat),
        },
        "openvino_npu_minilm": {
            "recall_at_5": avg(npu_r5),
            "mrr": avg(npu_mrr),
            "p50_ms": round(sorted(npu_lat)[len(npu_lat) // 2], 3) if npu_lat else None,
            "p95_ms": p95(npu_lat) if npu_lat else None,
            "meta": ov_bench_json,
        },
    }


def main() -> int:
    report: dict[str, Any] = {"timestamp": time.strftime("%Y-%m-%dT%H:%M:%S")}

    # 1. Real Kohaku Challenge (read-only)
    redfox = AGENT_ROOT / "Kohaku_RedFox.blend"
    motions = AGENT_ROOT / "Kohaku_Motions.blend"
    fox_glb = AGENT_ROOT / "artifacts" / "red_fox.glb"

    kohaku: dict[str, Any] = {"assets_present": {
        "Kohaku_RedFox.blend": redfox.exists(),
        "Kohaku_Motions.blend": motions.exists(),
        "red_fox.glb": fox_glb.exists(),
    }}
    if BLENDER_EXE.exists() and redfox.exists():
        kohaku["redfox_blend"] = run_blender_inspect(redfox)
    if BLENDER_EXE.exists() and motions.exists():
        kohaku["motions_blend"] = run_blender_inspect(motions)
    if fox_glb.exists():
        kohaku["red_fox_glb"] = run_trimesh_inspect(fox_glb)

    # Generate fresh isolated fox tail candidate based on inspected reference dimensions
    if BLENDER_EXE.exists() and kohaku.get("redfox_blend", {}).get("ok"):
        rf = kohaku["redfox_blend"]
        tail_len = 0.65
        tail_rad = 0.14
        for arm in rf.get("armatures", []):
            tb = arm.get("tail_bones", [])
            if tb:
                tail_len = max(0.3, sum(float(b["length"]) for b in tb))
                break
        with tempfile.TemporaryDirectory() as td:
            out_b = Path(td) / "generated_kohaku_tail.blend"
            t0 = time.perf_counter()
            gen = subprocess.run(
                [str(BLENDER_EXE), "-b", "--factory-startup", "--python-expr", GEN_TAIL_PY, "--", str(out_b), str(round(tail_len, 4)), str(tail_rad)],
                capture_output=True, text=True, timeout=60,
            )
            gen_ms = round((time.perf_counter() - t0) * 1000.0, 2)
            cand_info = run_blender_inspect(out_b) if out_b.exists() else {"ok": False, "error": gen.stderr[-300:]}
            kohaku["generated_tail_candidate"] = {
                "target_tail_length": round(tail_len, 4),
                "gen_rc": gen.returncode,
                "gen_elapsed_ms": gen_ms,
                "gen_stdout": gen.stdout.strip().splitlines()[-1] if gen.stdout.strip() else "",
                "re_inspected": {
                    "ok": cand_info.get("ok"),
                    "object_count": cand_info.get("object_count"),
                    "total_vertices": cand_info.get("total_vertices"),
                    "total_faces": cand_info.get("total_faces"),
                    "scene_dimensions": cand_info.get("scene_dimensions"),
                    "armatures": cand_info.get("armatures"),
                },
            }
    report["kohaku_challenge"] = kohaku

    # 2. RAG Accuracy & Latency Benchmark
    report["rag_benchmark"] = eval_rag_metrics()

    out_path = AGENT_ROOT / "docs" / "benchmarks" / "knowledge_results_raw.json"
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
