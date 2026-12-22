#!/usr/bin/env python3
"""Ingest verified organic modeling backend documentation into NINE-Agent SQLite RAG v4.

Stores docs strictly under `collection='modeling_docs'` with provenance metadata (source URI,
version, license, retrieval date) so Clean Room workflows can query technical APIs without
touching or retrieving existing 3D mesh assets.
"""

from __future__ import annotations

import hashlib
import json
import sqlite3
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DB_PATH = ROOT / ".nine-agent" / "nine_agent.db"
NOW = datetime.now(timezone.utc).isoformat()

DOCS = [
    ("docs/modeling/BACKEND_RESEARCH.md", "Modeling Backend Research (BAB 0.5.6 & sand3d 1.8.0)", ["modeling", "bab", "sand3d", "research"], "MIT"),
    ("docs/modeling/INSTALLATION.md", "Organic Modeling Backend Installation Guide", ["modeling", "install", "windows"], "MIT"),
    ("docs/modeling/BACKEND_ARCHITECTURE.md", "Organic Modeling Backend Architecture", ["modeling", "architecture", "clean-room", "hive"], "MIT"),
    ("docs/modeling/TOOL_REFERENCE.md", "Modeling Backend Tool Reference (104 tools + MCP)", ["modeling", "tools", "mcp", "api"], "MIT"),
    (".nine-agent/backends/blender-agent-bridge/docs/IMPLICIT_SHAPE_PROGRAMS.md", "Blender Agent Bridge 0.5.6 Implicit Shape Programs", ["bab", "sdf", "shape-program", "gpl-3.0"], "GPL-3.0-or-later"),
    ("skills/organic-modeling/SKILL.md", "Skill: Organic Modeling (BAB SDF)", ["skill", "organic", "sdf"], "MIT"),
    ("skills/procedural-modeling-sand3d/SKILL.md", "Skill: Procedural Modeling (sand3d 1.8.0)", ["skill", "sand3d", "procedural", "apache-2.0"], "MIT"),
    ("skills/modeling-backend-selection/SKILL.md", "Skill: Modeling Backend Selection", ["skill", "router", "selection"], "MIT"),
    ("skills/mesh-qa/SKILL.md", "Skill: Mesh QA & Welded Manifold Check", ["skill", "qa", "manifold"], "MIT"),
]


def chunk_markdown(text: str, max_chars: int = 1800) -> list[tuple[str, str]]:
    chunks: list[tuple[str, str]] = []
    section = "overview"
    buf: list[str] = []
    size = 0
    for line in text.splitlines():
        if line.startswith("#"):
            if buf:
                chunks.append((section, "\n".join(buf).strip()))
                buf, size = [], 0
            section = line.lstrip("#").strip()[:80]
        if size + len(line) + 1 > max_chars and buf:
            chunks.append((section, "\n".join(buf).strip()))
            buf, size = [], 0
        buf.append(line)
        size += len(line) + 1
    if buf:
        chunks.append((section, "\n".join(buf).strip()))
    return [(s, c) for s, c in chunks if c]


def main() -> int:
    if not DB_PATH.is_file():
        print(f"DB missing: {DB_PATH}")
        return 1
    conn = sqlite3.connect(str(DB_PATH))
    conn.execute("PRAGMA foreign_keys = ON")
    inserted = 0
    updated = 0
    chunks_total = 0

    for rel, title, tags, lic in DOCS:
        p = ROOT / rel
        if not p.is_file():
            print(f"SKIP missing: {rel}")
            continue
        text = p.read_text(encoding="utf-8", errors="replace")
        chash = hashlib.sha256(text.encode("utf-8")).hexdigest()
        uri = f"local://modeling-docs/{rel.replace(chr(92), '/')}"
        meta_tags = json.dumps(tags + [f"license:{lic}", "asset_kind:technical_doc", "clean_room:allowed"])

        conn.execute(
            """INSERT INTO rag_sources(source_uri, source_type, workspace, trust_status, created_at, updated_at)
               VALUES (?, 'technical_doc', ?, 'verified_local_doc', ?, ?)
               ON CONFLICT(source_uri) DO UPDATE SET updated_at=excluded.updated_at""",
            (uri, str(ROOT), NOW, NOW),
        )
        existing = conn.execute("SELECT id, content_hash FROM rag_documents WHERE source_uri=?", (uri,)).fetchone()
        chunks = chunk_markdown(text)
        if existing:
            doc_id, old_hash = existing
            if old_hash == chash:
                chunks_total += len(chunks)
                continue
            old_cids = [r[0] for r in conn.execute("SELECT id FROM rag_chunks WHERE doc_id=?", (doc_id,)).fetchall()]
            for cid in old_cids:
                conn.execute("DELETE FROM rag_chunks_fts WHERE rowid=?", (cid,))
            conn.execute("DELETE FROM rag_chunks WHERE doc_id=?", (doc_id,))
            conn.execute(
                """UPDATE rag_documents SET title=?, tags_json=?, content_hash=?, char_count=?, chunk_count=?,
                   updated_at=?, revision=revision+1, trust_status='verified_local_doc', source_type='technical_doc'
                   WHERE id=?""",
                (title, meta_tags, chash, len(text), len(chunks), NOW, doc_id),
            )
            updated += 1
        else:
            cur = conn.execute(
                """INSERT INTO rag_documents(collection, source_type, source_uri, title, tags_json,
                   content_hash, char_count, chunk_count, created_at, updated_at, workspace, owner,
                   visibility, summary, trust_status, revision, is_summary)
                   VALUES ('modeling_docs', 'technical_doc', ?, ?, ?, ?, ?, ?, ?, ?, ?, 'sept',
                   'workspace', ?, 'verified_local_doc', 1, 0)""",
                (uri, title, meta_tags, chash, len(text), len(chunks), NOW, NOW, str(ROOT), text[:240]),
            )
            doc_id = cur.lastrowid
            inserted += 1

        for idx, (sec, body) in enumerate(chunks):
            cur = conn.execute(
                """INSERT INTO rag_chunks(doc_id, chunk_index, section, content, token_estimate, embedding_dim, embedding_model)
                   VALUES (?, ?, ?, ?, ?, 0, 'fts5-only-doc-index')""",
                (doc_id, idx, sec, body, max(1, round(len(body) / 3.5))),
            )
            cid = cur.lastrowid
            conn.execute("INSERT INTO rag_chunks_fts(rowid, section, content) VALUES (?, ?, ?)", (cid, sec, body))
            chunks_total += 1

    conn.commit()
    total_docs = conn.execute("SELECT COUNT(*) FROM rag_documents WHERE collection='modeling_docs'").fetchone()[0]
    fts_hits = conn.execute("SELECT COUNT(*) FROM rag_chunks_fts WHERE rag_chunks_fts MATCH 'adaptive_dual OR loft'").fetchone()[0]
    conn.close()
    print(json.dumps({"ok": True, "inserted": inserted, "updated": updated, "chunks_indexed": chunks_total, "modeling_docs_total": total_docs, "fts_sanity_hits": fts_hits}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
