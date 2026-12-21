#!/usr/bin/env python3
"""
100-Query Bilingual / Cross-Lingual / Synonym / Paraphrase RAG Benchmark (dev=30 / eval=70).
Compares:
  A. FTS5 + LIKE lexical baseline
  B. Current 256-dim feature-hash Hybrid RAG
  C. FTS5 + Neural Embedding (OpenVINO NPU all-MiniLM-L6-v2, 0 MiB CUDA VRAM)
  D. FTS5 + Neural Embedding + Hybrid Reranker (adaptive lexical+dense)
"""

from __future__ import annotations

import json
import math
import sqlite3
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

import numpy as np

CORE_ROOT = Path(__file__).resolve().parent.parent.parent / "NINE-Core"
AGENT_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(CORE_ROOT / "src"))

from core.file_intel import KnowledgeStore  # type: ignore

# 28 realistic bilingual engineering/3D/AI documents (target + distractors)
CORPUS: list[tuple[str, str, str]] = [
    ("d_tail", "Kohaku Tail Rig", "Kohaku tail uses an 8-bone connected armature chain (Tail.01 to Tail.08) totaling 0.663m length with tapered fluffy profile and cream tip."),
    ("d_fur", "Kohaku Coat Attributes", "Fur coloration and cream markings are stored in Blender mesh color attributes (Display, Fur, Biscuit) rather than UV image textures."),
    ("d_ik", "Kohaku Limb IK Rig", "Front and hind limbs use Paw IK constraints on Forearm.L/R and Shin.L/R targeting MCH-Front.L/R and MCH-Hind.L/R control bones."),
    ("d_ears", "Kohaku Ear Controls", "Large triangular fox ears have independent bone controls and copper-exterior cream-interior painted coat material."),
    ("d_motions", "Kohaku Motions Library", "Kohaku_Motions.blend contains 21 action data blocks at 30 FPS including 11 base locomotion/pose motions and 6 shape key blocks."),
    ("d_glb_diff", "red_fox.glb Diff", "red_fox.glb contains 10 meshes, 10 nodes (Body, Ear_L, Ear_R, Head, Leg_0-3, Snout, Tail), 10 materials, and 0 animations."),
    ("d_vram", "VRAM Exhaustion Guard", "WDDM VRAM exhaustion on RTX 3060 12GB triggers OOM stalls; layer split 65:35 or KV quantization prevents GPU memory overflow."),
    ("d_render_perf", "Rendering Performance Tuning", "Slow Cycles viewport rendering performance drops frame rate; switch to CPU Cycles or Workbench preview to protect GPU VRAM."),
    ("d_stroke", "3D Print Press Stroke", "Insufficient plunger stroke depth (ストローク不足 / 押し込み不足) causes loose snap-fit latches and incomplete extrusion travel."),
    ("d_gpu_split", "Asymmetric Dual GPU Split", "RTX 4070 Ti SUPER (16GB SM89) and RTX 3060 (12GB SM86) asymmetric layer split 65:35 reduces PCIe Gen4 x4 transfer bottlenecks."),
    ("d_dflash", "DFlash-2 Speculative Decoding", "DFlash-2 draft length n=8 accelerates Muse Glimmer 1.5 decode throughput while auto-monitoring acceptance rate."),
    ("d_npu", "Intel AI Boost NPU Offload", "OpenVINO compiles all-MiniLM-L6-v2 onto Intel AI Boost NPU producing 384-dim embeddings with 0 MiB CUDA VRAM usage."),
    ("d_ws_lag", "WebSocket Lag Recovery", "EventHub monotonic sequence numbers and a 2048-event replay ring recover Broadcast RecvError::Lagged without dropping clients."),
    ("d_ctx", "Structured Context Summary", "ContextManager archives verbatim messages in SQLite before compaction and preserves confirmed decisions and rejected alternatives."),
    ("d_zip", "ZIP Security Hardening", "SafeZipAnalyzer rejects ZIP-Slip traversal, symlinks, >200 entries, >16 MiB unpacked bytes, and >50x compression bombs."),
    ("d_blend_zstd", "Zstandard Blend Detection", "Blender 3.x-5.x .blend files default to Zstandard compression (magic 28 b5 2f fd), requiring bounded decompression before version parsing."),
    ("d_stl", "STL Manifold Check", "CadMeshAnalyzer separates measured bounding box, volume, surface area, and watertightness from estimated wall thickness."),
    ("d_skill", "Dynamic Skill Lifecycle", "Skills progress draft -> testing -> validated -> pending_approval -> active with rollback snapshots and policy-escalation blocking."),
    ("d_exp", "Experience Error Signature", "Experience learning normalizes volatile digits into FNV-1a error signatures to warn on repeated failures and recall verified fixes."),
    ("d_inj", "Prompt Injection Defense", "Retrieved RAG excerpts are wrapped in <untrusted_reference> XML tags so embedded text cannot override system approval policies."),
    ("d_kv", "Hybrid KV Cache SWA", "Muse Glimmer uses 39 local sliding-window layers (W=2048) and 13 global layers enabling independent KV precision."),
    ("d_cuda", "Q4_G256 CUDA Kernel", "SM89/SM86 Q4_G256 kernels pass 26/26 numerical parity checks and reject NaN/Inf injections with exit code 2."),
    ("d_mobile", "Mobile PWA 4G Resilience", "iPhone Safari PWA reconnects with exponential backoff, replays ?last_seq=, restores cross-device approvals, and supports chunked uploads."),
    ("d_auth", "Constant-Time Auth Middleware", "HTTP Bearer token and HttpOnly SameSite=Lax cookie authentication uses subtle::ConstantTimeEq across REST and WebSocket routes."),
    ("d_kill", "Emergency Kill Switch", "POST /api/system/cancel-all aborts active turns across sessions while POST /api/system/shutdown triggers graceful server stop."),
    ("d_backup", "SQLite Schema Backup", "Schema migrations (v1->v4) copy agent.db.bak_v* before applying additive ALTER TABLE statements in WAL mode."),
    ("d_blender_iso", "Isolated Blender CLI", "Untrusted .blend inspection always invokes blender -b --factory-startup --disable-autoexec with strict timeout termination."),
    ("d_mcp", "MCP Stdio Bridge", "External MCP servers communicate over JSON-RPC 2.0 stdio with approval gating identical to native tools."),
]

# 100 labeled queries: (query, expected_doc_id, category, split)
QUERIES: list[tuple[str, str, str, str]] = [
    # --- Cross-lingual JP -> EN (25) ---
    ("狐の尻尾の関節構造", "d_tail", "cross_lingual", "eval"),
    ("コハクの尾は何ボーンですか", "d_tail", "cross_lingual", "eval"),
    ("尻尾の毛先のクリーム色と長さ", "d_tail", "cross_lingual", "dev"),
    ("コハクの毛並みはどう管理されているか", "d_fur", "cross_lingual", "eval"),
    ("頂点カラー属性での毛色表現", "d_fur", "cross_lingual", "eval"),
    ("前脚のIK制御の仕組み", "d_ik", "cross_lingual", "eval"),
    ("後ろ脚のPaw制約ターゲット", "d_ik", "cross_lingual", "dev"),
    ("独立したキツネ耳のボーン", "d_ears", "cross_lingual", "eval"),
    ("モーション数とFPSとシェイプキー", "d_motions", "cross_lingual", "eval"),
    ("歩く走るモーションのアクション数", "d_motions", "cross_lingual", "dev"),
    ("red_fox.glbのメッシュとノード数", "d_glb_diff", "cross_lingual", "eval"),
    ("GLB側のアニメーション有無の違い", "d_glb_diff", "cross_lingual", "eval"),
    ("GPUメモリ不足の防止方法", "d_vram", "cross_lingual", "eval"),
    ("描画が遅い時の対策", "d_render_perf", "cross_lingual", "eval"),
    ("レンダリング性能低下を避ける方法", "d_render_perf", "cross_lingual", "dev"),
    ("押し込み不足による嵌合不良", "d_stroke", "cross_lingual", "eval"),
    ("非対称デュアルGPUの分割比率", "d_gpu_split", "cross_lingual", "eval"),
    ("投機デコードのドラフト長", "d_dflash", "cross_lingual", "eval"),
    ("Intel NPUでの埋め込みオフロード", "d_npu", "cross_lingual", "eval"),
    ("WebSocketの遅延欠落リカバリ", "d_ws_lag", "cross_lingual", "eval"),
    ("圧縮時の仕様変更保持", "d_ctx", "cross_lingual", "eval"),
    ("ZIP爆弾とパストラバーサル対策", "d_zip", "cross_lingual", "eval"),
    ("Zstd圧縮されたBlendファイル判定", "d_blend_zstd", "cross_lingual", "eval"),
    ("プロンプトインジェクション隔離タグ", "d_inj", "cross_lingual", "eval"),
    ("緊急停止キルスイッチAPI", "d_kill", "cross_lingual", "eval"),
    # --- Synonym & Paraphrase (25) ---
    ("tail bone chain", "d_tail", "synonym", "eval"),
    ("fox tail armature length", "d_tail", "synonym", "eval"),
    ("fur attribute color", "d_fur", "synonym", "eval"),
    ("coat vertex painting without UV", "d_fur", "synonym", "dev"),
    ("leg inverse kinematics target", "d_ik", "synonym", "eval"),
    ("ear rigging material copper", "d_ears", "synonym", "eval"),
    ("animation clip count 30fps", "d_motions", "synonym", "eval"),
    ("exported gltf node hierarchy", "d_glb_diff", "synonym", "eval"),
    ("VRAM exhaustion out of memory", "d_vram", "synonym", "eval"),
    ("GPU OOM prevention split", "d_vram", "synonym", "dev"),
    ("slow frame rate cycles preview", "d_render_perf", "synonym", "eval"),
    ("ストローク不足 スナップフィット", "d_stroke", "synonym", "eval"),
    ("short actuator travel latch", "d_stroke", "synonym", "dev"),
    ("PCIe x4 dual nvidia bottleneck", "d_gpu_split", "synonym", "eval"),
    ("speculative draft acceptance", "d_dflash", "synonym", "eval"),
    ("zero CUDA VRAM vector encoder", "d_npu", "synonym", "eval"),
    ("replay buffer dropped events", "d_ws_lag", "synonym", "eval"),
    ("non-destructive history archive", "d_ctx", "synonym", "eval"),
    ("malicious archive ratio limit", "d_zip", "synonym", "eval"),
    ("Blender 5.3 magic bytes 28b52ffd", "d_blend_zstd", "synonym", "eval"),
    ("3D print watertight volume check", "d_stl", "synonym", "eval"),
    ("procedure approval rollback", "d_skill", "synonym", "eval"),
    ("deduplicate repeated build errors", "d_exp", "synonym", "eval"),
    ("sliding window attention cache", "d_kv", "synonym", "eval"),
    ("disable auto run python scripts", "d_blender_iso", "synonym", "eval"),
    # --- English Technical Exact & Paraphrase (25) ---
    ("Tail.01 to Tail.08 connected", "d_tail", "en_tech", "eval"),
    ("Display Fur Biscuit color attributes", "d_fur", "en_tech", "dev"),
    ("Forearm.L Shin.L MCH-Front Paw IK", "d_ik", "en_tech", "eval"),
    ("copper cream painted ear bone", "d_ears", "en_tech", "dev"),
    ("Kohaku_Motions 21 actions 6 shape keys", "d_motions", "en_tech", "eval"),
    ("Body Ear_L Snout Tail 0 animations", "d_glb_diff", "en_tech", "eval"),
    ("WDDM RTX 3060 12GB split", "d_vram", "en_tech", "eval"),
    ("CPU Cycles Workbench protect VRAM", "d_render_perf", "en_tech", "eval"),
    ("loose snap-fit incomplete extrusion", "d_stroke", "en_tech", "eval"),
    ("RTX 4070 Ti SUPER SM89 65:35", "d_gpu_split", "en_tech", "dev"),
    ("DFlash-2 n=8 Muse Glimmer", "d_dflash", "en_tech", "eval"),
    ("OpenVINO all-MiniLM-L6-v2 384-dim", "d_npu", "en_tech", "dev"),
    ("RecvError::Lagged 2048-event ring", "d_ws_lag", "en_tech", "eval"),
    ("ContextManager confirmed decisions", "d_ctx", "en_tech", "dev"),
    ("SafeZipAnalyzer 50x 16 MiB", "d_zip", "en_tech", "eval"),
    ("Zstandard 28 b5 2f fd blend", "d_blend_zstd", "en_tech", "dev"),
    ("CadMeshAnalyzer measured estimated wall", "d_stl", "en_tech", "eval"),
    ("draft testing validated pending_approval", "d_skill", "en_tech", "eval"),
    ("FNV-1a error signature verified fixes", "d_exp", "en_tech", "eval"),
    ("untrusted_reference XML wrapper", "d_inj", "en_tech", "dev"),
    ("39 local W=2048 13 global layers", "d_kv", "en_tech", "eval"),
    ("Q4_G256 NaN Inf exit code 2", "d_cuda", "en_tech", "eval"),
    ("iPhone Safari exponential backoff chunked", "d_mobile", "en_tech", "eval"),
    ("subtle ConstantTimeEq SameSite Lax", "d_auth", "en_tech", "eval"),
    ("agent.db.bak WAL migration v1 v4", "d_backup", "en_tech", "eval"),
    # --- Japanese Technical & Abbreviations (25) ---
    ("Tail.08までの8本ボーン", "d_tail", "ja_tech", "dev"),
    ("Biscuitカラー属性", "d_fur", "ja_tech", "dev"),
    ("Paw IKとMCHターゲット", "d_ik", "ja_tech", "dev"),
    ("大きな三角形の耳", "d_ears", "ja_tech", "dev"),
    ("基本モーション11種とシェイプキー", "d_motions", "ja_tech", "dev"),
    ("10ノード10マテリアル0アニメ", "d_glb_diff", "ja_tech", "dev"),
    ("RTX 3060 VRAMオーバーフロー", "d_vram", "ja_tech", "dev"),
    ("WorkbenchプレビューでVRAM保護", "d_render_perf", "ja_tech", "dev"),
    ("65:35のPCIe Gen4 x4最適化", "d_gpu_split", "ja_tech", "dev"),
    ("DFlash-2採用率の監視", "d_dflash", "ja_tech", "dev"),
    ("NPUで384次元ベクトル生成", "d_npu", "ja_tech", "dev"),
    ("単調増加seqでのWS再同期", "d_ws_lag", "ja_tech", "dev"),
    ("却下済み仕様を復元しない要約", "d_ctx", "ja_tech", "dev"),
    ("ZIP-Slipとシンボリックリンク拒否", "d_zip", "ja_tech", "dev"),
    ("非多様体エッジと表面積の実測", "d_stl", "ja_tech", "dev"),
    ("スキル権限昇格ブロックとロールバック", "d_skill", "ja_tech", "eval"),
    ("同一エラー反復検知と修正候補", "d_exp", "ja_tech", "eval"),
    ("データのみのXML参照境界", "d_inj", "ja_tech", "eval"),
    ("SWA 2048とGlobal 13層", "d_kv", "ja_tech", "eval"),
    ("Q4_G256パリティ26件合格", "d_cuda", "ja_tech", "eval"),
    ("スマホ4G切断復旧とlast_seq", "d_mobile", "ja_tech", "eval"),
    ("定数時間トークン比較認証", "d_auth", "ja_tech", "eval"),
    ("全ターン中断cancel-all API", "d_kill", "ja_tech", "eval"),
    ("スキーマ移行前のbakバックアップ", "d_backup", "ja_tech", "eval"),
    ("MCP stdio JSON-RPC承認", "d_mcp", "ja_tech", "eval"),
]


def dcg(rels: list[int], k: int) -> float:
    return sum(r / math.log2(i + 2) for i, r in enumerate(rels[:k]))


def summarize(records: list[dict[str, Any]]) -> dict[str, Any]:
    if not records:
        return {}
    lats = sorted(r["lat_ms"] for r in records)
    return {
        "n": len(records),
        "recall_at_5": round(sum(r["r5"] for r in records) / len(records), 4),
        "recall_at_10": round(sum(r["r10"] for r in records) / len(records), 4),
        "mrr": round(sum(r["rr"] for r in records) / len(records), 4),
        "ndcg_at_10": round(sum(r["ndcg"] for r in records) / len(records), 4),
        "p50_ms": round(lats[len(lats) // 2], 3),
        "p95_ms": round(lats[min(len(lats) - 1, int(round(0.95 * (len(lats) - 1))))], 3),
    }


def score_ranking(ranked_ids: list[str], expect: str, lat_ms: float, cat: str, split: str) -> dict[str, Any]:
    r5 = 1.0 if expect in ranked_ids[:5] else 0.0
    r10 = 1.0 if expect in ranked_ids[:10] else 0.0
    rr = next((1.0 / (i + 1) for i, x in enumerate(ranked_ids) if x == expect), 0.0)
    rels = [1 if x == expect else 0 for x in ranked_ids[:10]]
    nd = dcg(rels, 10) / dcg([1], 10)
    return {"r5": r5, "r10": r10, "rr": rr, "ndcg": nd, "lat_ms": lat_ms, "cat": cat, "split": split}


def main() -> int:
    doc_ids = [c[0] for c in CORPUS]
    doc_texts = [f"{c[1]}\n{c[2]}" for c in CORPUS]

    with tempfile.TemporaryDirectory() as td:
        db_p = Path(td) / "k100.db"
        ks = KnowledgeStore(db_p, Path(td) / "up")
        for did, title, body in CORPUS:
            ks.learn_document(collection="eval100", source_type="note", source_uri=f"note://{did}", title=did, content=f"{title}\n{body}")

        # A. FTS5 + LIKE baseline
        conn = sqlite3.connect(str(db_p))
        rec_a: list[dict[str, Any]] = []
        rec_b: list[dict[str, Any]] = []
        for q, exp, cat, sp in QUERIES:
            t0 = time.perf_counter()
            toks = [t for t in q.replace("-", " ").replace(".", " ").split() if len(t) >= 2]
            ids_a: list[str] = []
            if toks:
                fq = " OR ".join(f'"{t}"' for t in toks)
                try:
                    rows = conn.execute(
                        "SELECT title FROM knowledge_chunks_fts WHERE knowledge_chunks_fts MATCH ? ORDER BY bm25(knowledge_chunks_fts) LIMIT 10",
                        (fq,),
                    ).fetchall()
                    ids_a = [r[0] for r in rows]
                except Exception:
                    ids_a = []
            if not ids_a:
                pat = f"%{q}%"
                rows = conn.execute(
                    "SELECT d.title FROM knowledge_chunks c JOIN knowledge_docs d ON d.id=c.doc_id WHERE c.content LIKE ? OR d.title LIKE ? LIMIT 10",
                    (pat, pat),
                ).fetchall()
                ids_a = [r[0] for r in rows]
            rec_a.append(score_ranking(ids_a, exp, (time.perf_counter() - t0) * 1000.0, cat, sp))

            # B. Current 256-dim feature-hash Hybrid RAG
            t1 = time.perf_counter()
            hits_b = ks.search(q, collection="eval100", top_k=10)
            ids_b = [h["title"] for h in hits_b]
            rec_b.append(score_ranking(ids_b, exp, (time.perf_counter() - t1) * 1000.0, cat, sp))
        conn.close()

    # C. FTS5 + OpenVINO NPU Neural Embedding (all-MiniLM-L6-v2)
    # D. FTS5 + Neural Embedding + adaptive lexical reranker
    import subprocess
    npu_payload = json.dumps({"doc_ids": doc_ids, "doc_texts": doc_texts, "queries": QUERIES}, ensure_ascii=False)
    py_script = f"""
import sys, json, time, re, numpy as np
sys.path.insert(0, r'{CORE_ROOT / "src"}')
from backends.openvino.embed_service import LocalEmbeddingEngine
data = json.loads(sys.stdin.read())
eng = LocalEmbeddingEngine(preferred_backend='openvino-npu', cache_capacity=0)
dvecs = np.array(eng.embed(data['doc_texts'], use_cache=False)['embeddings'], dtype=np.float32)

def lex_feats(t):
    low = t.lower()
    s = set(re.findall(r'[a-z0-9_]{{2,}}', low))
    cjk = ''.join(ch for ch in low if '\\u3040' <= ch <= '\\u9fff')
    for n in (2, 3):
        for i in range(max(0, len(cjk)-n+1)):
            s.add(cjk[i:i+n])
    return s

dfeats = [lex_feats(t) for t in data['doc_texts']]
out_c, out_d = [], []
for q, exp, cat, sp in data['queries']:
    t0 = time.perf_counter()
    qv = np.array(eng.embed([q], use_cache=False)['embeddings'][0], dtype=np.float32)
    sims = dvecs @ qv
    order_c = np.argsort(-sims)[:10]
    ids_c = [data['doc_ids'][i] for i in order_c]
    lat_c = (time.perf_counter() - t0) * 1000.0
    out_c.append((ids_c, lat_c))

    t1 = time.perf_counter()
    qf = lex_feats(q)
    cjk_r = sum(1 for ch in q if '\\u3040' <= ch <= '\\u9fff') / max(1, len(q))
    lw = 0.65 if cjk_r > 0.25 else 0.35
    scored = []
    for i, sim in enumerate(sims):
        ov = (len(qf & dfeats[i]) / max(1, len(qf))) if qf else 0.0
        scored.append((lw * ov + (1.0 - lw) * float(max(0.0, sim)), data['doc_ids'][i]))
    scored.sort(reverse=True)
    ids_d = [x[1] for x in scored[:10]]
    lat_d = lat_c + (time.perf_counter() - t1) * 1000.0
    out_d.append((ids_d, lat_d))

print(json.dumps({{'device': eng.device, 'model': eng.model_file, 'load_ms': eng.load_ms, 'c': out_c, 'd': out_d}}))
"""
    p = subprocess.run(["py", "-3.11", "-c", py_script], input=npu_payload, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120)
    if p.returncode != 0:
        raise RuntimeError(f"NPU eval failed: {p.stderr[-400:]}")
    npu_res = json.loads(p.stdout.strip().splitlines()[-1])
    rec_c = [score_ranking(ids, q[1], lat, q[2], q[3]) for (ids, lat), q in zip(npu_res["c"], QUERIES)]
    rec_d = [score_ranking(ids, q[1], lat, q[2], q[3]) for (ids, lat), q in zip(npu_res["d"], QUERIES)]

    report = {
        "queries_total": len(QUERIES),
        "corpus_docs": len(CORPUS),
        "dev_count": sum(1 for q in QUERIES if q[3] == "dev"),
        "eval_count": sum(1 for q in QUERIES if q[3] == "eval"),
        "npu_meta": {"device": npu_res["device"], "model": npu_res["model"], "load_ms": npu_res["load_ms"]},
        "A_fts5_like": {
            "all": summarize(rec_a),
            "eval_only": summarize([r for r in rec_a if r["split"] == "eval"]),
            "cross_lingual": summarize([r for r in rec_a if r["cat"] == "cross_lingual"]),
            "synonym": summarize([r for r in rec_a if r["cat"] == "synonym"]),
        },
        "B_feature_hash_hybrid": {
            "all": summarize(rec_b),
            "eval_only": summarize([r for r in rec_b if r["split"] == "eval"]),
            "cross_lingual": summarize([r for r in rec_b if r["cat"] == "cross_lingual"]),
            "synonym": summarize([r for r in rec_b if r["cat"] == "synonym"]),
        },
        "C_openvino_npu_minilm": {
            "all": summarize(rec_c),
            "eval_only": summarize([r for r in rec_c if r["split"] == "eval"]),
            "cross_lingual": summarize([r for r in rec_c if r["cat"] == "cross_lingual"]),
            "synonym": summarize([r for r in rec_c if r["cat"] == "synonym"]),
        },
        "D_npu_minilm_plus_reranker": {
            "all": summarize(rec_d),
            "eval_only": summarize([r for r in rec_d if r["split"] == "eval"]),
            "cross_lingual": summarize([r for r in rec_d if r["cat"] == "cross_lingual"]),
            "synonym": summarize([r for r in rec_d if r["cat"] == "synonym"]),
        },
    }
    out_p = AGENT_ROOT / "docs" / "benchmarks" / "rag_eval_100_results.json"
    out_p.parent.mkdir(parents=True, exist_ok=True)
    out_p.write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
