# Hybrid RAG Retrieval (RRF Fusion)

Implemented in [knowledge.rs](../crates/nine-memory/src/knowledge.rs) and [rag.rs](../crates/nine-memory/src/rag.rs).

## Retrieval Channels

1. **SQLite FTS5 BM25** (`rag_chunks_fts`): strong on identifiers, paths, and English terms.
2. **Local 256-dim CJK Bigram/Trigram + ASCII Vector** (`local-hybrid-cjk-v1`): lightweight offline fallback only — 100-query eval ([KNOWLEDGE_RESULTS.md](benchmarks/KNOWLEDGE_RESULTS.md)) proved it gives **0.08 Recall@5** on JP→EN cross-lingual queries (same as FTS5+LIKE).
3. **External 384-dim Neural Vector** (`rag_chunk_embeddings`, e.g., OpenVINO NPU `all-MiniLM-L6-v2` via `NINE-Core /nine/embeddings`): **0.68** JP→EN R@5 (`0.80` with adaptive lexical reranker, **0.88** overall R@5, **0 MiB CUDA VRAM**).
4. **Exact Phrase / Title Boost**.
5. **Entity / Symbol Lookup** (`rag_entities`).

## Fusion & Output

- Fused with **Reciprocal Rank Fusion** (`k = 60.0`), optional per-document diversification (default max 3 chunks per doc), workspace isolation, and expiration filtering.
- Every hit emits a structured `Citation`:
  `source_id`, `document_id`, `chunk_id`, `source_path`, `location`, `relevance`, `retrieval_method`, `excerpt`, `revision`, `trust_status`.
- Auto-injected context is wrapped in `<untrusted_reference>` XML tags to mitigate indirect prompt injection.

## Structure-Aware Chunking

- Markdown headings & code fences with line-number ranges (`rag.rs::chunk_text_smart`).
- Symbol-boundary chunks for source code (`analyzers.rs::CodeSymbolAnalyzer`).
- Object/armature chunks for Blender `.blend` scenes (`analyzers.rs::BlenderSceneAnalyzer`).
