# Persistent Memory & Knowledge Base Architecture (Schema v4)

Implemented in `crates/nine-memory` (`lib.rs`, `rag.rs`, `knowledge.rs`, `experience.rs`). See also [KNOWLEDGE_BASE.md](KNOWLEDGE_BASE.md), [RAG.md](RAG.md), and [EXPERIENCE_LEARNING.md](EXPERIENCE_LEARNING.md).

## 1. Storage Engine & Reliability

- **SQLite WAL Mode**: `PRAGMA journal_mode = WAL`, `PRAGMA synchronous = NORMAL`, `PRAGMA foreign_keys = ON`.
- **Lock Contention Handling**: `PRAGMA busy_timeout = 5000` plus bounded exponential-backoff retries (up to 4 attempts) specifically for retryable `SQLITE_BUSY` / `SQLITE_LOCKED` errors.
- **Zero Panic Locks**: All mutex acquisitions return `MemoryError::LockPoisoned` instead of calling `.unwrap()`.
- **Typed Error Hierarchy (`MemoryError`)**: Explicitly distinguishes `DbOpen`, `LockPoisoned`, `Busy` (retryable), `ReadOnly`, `CorruptedData`, `MigrationFailed`, `Serialization`, `Sqlite`, and `Io`.
- **Safe Schema Migrations (`v1 -> v2 -> v3 -> v4`)**:
  - Tracks schema version via `PRAGMA user_version` (`CURRENT_SCHEMA_VERSION = 4`).
  - Before applying a migration to an existing database, automatically copies `<db>.bak_v{from}_{timestamp}` so user memories, RAG knowledge, experiences, and sessions remain recoverable.
  - Preserves 100% of existing rows while adding v4 cognitive `layer` column, `rag_sources`, `rag_revisions`, `rag_entities`, `rag_relations`, `rag_chunk_embeddings`, `experiences`, and `attachments_registry`.

## 2. Memory Scopes & Metadata

Supported `MemoryScope` values:

- `global`
- `user`
- `workspace` (default; normalized per workspace path)
- `project`
- `session`
- `temporary`

Every `MemoryEntry` stores:

| Field | Description |
|---|---|
| `scope` | Isolation boundary preventing cross-project leakage |
| `category` | `decision`, `fact`, `preference`, `codebase`, `error_fix`, etc. |
| `title` / `content` | Concise title and durable body |
| `tags` | JSON string array for filtering |
| `importance` | `1..=10` priority score |
| `confidence` | `0.0..=1.0` certainty score |
| `source` | Provenance (`agent`, `ui`, `user`, `compaction`, etc.) |
| `pinned` | Whether eligible for pinned system-prompt injection |
| `created_at` / `updated_at` / `last_accessed` | Lifecycle timestamps |
| `superseded_by` | Optional ID of a newer memory that replaced this entry |
| `expires_at` | Optional TTL expiration timestamp |

## 3. Deduplication, Superseding & Lifecycle

- **Exact Deduplication**: Storing a memory with identical `(scope, title, content)` refreshes `updated_at` / metadata instead of inserting duplicates.
- **Automatic Superseding**: Storing a new entry with the same `(scope, title)` but updated `content` inserts the new revision and sets `superseded_by = <new_id>` on the previous active record so obsolete specifications are never mixed into active retrieval.
- **Expiration**: Queries automatically filter out rows where `superseded_by IS NOT NULL` or `expires_at <= now`.

## 4. Japanese & English Search (FTS5 + LIKE Fallback)

SQLite FTS5's default `unicode61` tokenizer splits ASCII words cleanly but does not segment unspaced Japanese phrases reliably. `memory_search` therefore combines:

1. **FTS5 BM25** lookup (`memories_fts`) for fast tokenized matches.
2. **Japanese-safe `LIKE` fallback** across `title`, `content`, and `tags` when FTS5 returns insufficient matches or contains CJK substrings.
3. Access tracking (`last_accessed` updated on retrieval).

Neural embeddings are stored in `rag_chunk_embeddings` (384-dim `all-MiniLM-L6-v2` computed on Intel AI Boost NPU via `NINE-Core /nine/embeddings`) for Knowledge Base v4 RRF fusion. Cognitive memory layers (`working`/`episodic`/`semantic`/`procedural`/`user`/`project`) and conflict detection (`memory_conflicts`, `memory_forget`) are implemented in v4.

## 5. Token-Budgeted Pinned Memory Injection

Rather than injecting all stored memories unconditionally into every prompt, `AgentRuntime::build_system_prompt` calls `memory_pinned_within_budget(scope, max_tokens)` (default `1,200` tokens), selecting highest-importance non-expired pinned memories for the active workspace scope + `global`/`user` scopes while capping token footprint strictly.

## 6. Local-First Hybrid RAG Knowledge Base (Schema v3, `crates/nine-memory/src/rag.rs`)

- **Tables**: `rag_documents` (URI/source/collection/content hash/metadata), `rag_chunks` (structure-aware chunks + 256-dim `f32` L2-normalized local hash-projected vector BLOB), and `rag_chunks_fts` (FTS5 BM25 index).
- **Deduplication & Chunking**: Content-hash deduplication avoids re-indexing unchanged files/pages; chunking respects code/Markdown/paragraph boundaries.
- **Japanese + English Hybrid Retrieval**: Combines FTS5 BM25 scores with cosine similarity over 256-dim L2-normalized CJK bigram+trigram and ASCII word features — requiring zero external embedding model downloads or GPU VRAM.
- **Automatic Context Injection**: `build_system_prompt_for_query` injects matching chunks up to a strict budget cap (`max 1,000` tokens, `min_score = 0.25`).
- **Interfaces**: 6 `ToolCategory::Research` tools (`web_search`, `rag_ingest_local`, `rag_ingest_web`, `rag_research`, `rag_search`, `rag_manage`), `/rag [status|search|clear]`, `/api/rag*`, and Desktop/Mobile `📚 RAG ナレッジベース` panels.
