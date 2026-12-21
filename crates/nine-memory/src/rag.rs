//! Local-First SQLite RAG (Retrieval-Augmented Generation) Knowledge Store.
//!
//! Features:
//! - Persistent `rag_documents`, `rag_chunks`, and `rag_chunks_fts` (SQLite FTS5) tables
//! - Structure-aware chunking (Markdown headings, code fences, paragraph/line overlap)
//! - Content-hash deduplication & idempotent re-ingestion for both web URLs and local files
//! - Offline Japanese + English Hybrid Retrieval:
//!   1. SQLite FTS5 BM25 lexical scoring (identifiers, English words, paths, URLs)
//!   2. 256-dim L2-normalized feature-hashed vector cosine similarity over word tokens +
//!      CJK/Hiragana/Katakana character bigrams & trigrams (works seamlessly on Japanese prose
//!      without external tokenizers or extra GPU VRAM)
//!   3. Exact phrase / title / section boosts fused into a deterministic relevance score.

use crate::{estimate_rough_tokens, AgentStore, MemoryResult};
use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub const LOCAL_HYBRID_DIM: usize = 256;
pub const LOCAL_HYBRID_MODEL: &str = "local-hybrid-cjk-v1";
pub const DEFAULT_CHUNK_CHARS: usize = 900;
pub const DEFAULT_CHUNK_OVERLAP: usize = 160;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RagDocInput {
    pub collection: String,
    /// `"web"` | `"local_file"` | `"note"`
    pub source_type: String,
    pub source_uri: String,
    pub title: String,
    pub content: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub chunk_size: Option<usize>,
    #[serde(default)]
    pub chunk_overlap: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RagDocument {
    pub id: i64,
    pub collection: String,
    pub source_type: String,
    pub source_uri: String,
    pub title: String,
    pub tags: Vec<String>,
    pub content_hash: String,
    pub char_count: usize,
    pub chunk_count: usize,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RagIngestOutcome {
    pub doc_id: i64,
    pub collection: String,
    pub source_uri: String,
    pub title: String,
    /// `"created"` | `"updated"` | `"unchanged"`
    pub status: String,
    pub chunk_count: usize,
    pub char_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RagSearchHit {
    pub chunk_id: i64,
    pub doc_id: i64,
    pub collection: String,
    pub source_type: String,
    pub source_uri: String,
    pub title: String,
    pub section: String,
    pub chunk_index: usize,
    pub content: String,
    pub token_estimate: usize,
    pub score: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RagCollectionStat {
    pub collection: String,
    pub document_count: usize,
    pub chunk_count: usize,
    pub char_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RagStats {
    pub document_count: usize,
    pub chunk_count: usize,
    pub total_chars: usize,
    pub collections: Vec<RagCollectionStat>,
}

#[derive(Debug, Clone)]
pub struct TextChunk {
    pub section: String,
    pub content: String,
}

pub fn normalize_collection(raw: Option<&str>) -> String {
    let cleaned: String = raw
        .unwrap_or("default")
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else if c.is_whitespace() || c == '/' || c == '\\' {
                '-'
            } else {
                '_'
            }
        })
        .take(48)
        .collect();
    let trimmed = cleaned.trim_matches(['-', '_']).to_string();
    if trimmed.is_empty() {
        "default".to_string()
    } else {
        trimmed
    }
}

/// Deterministic 64-bit FNV-1a hex content hash for deduplication & change detection.
pub fn content_hash_hex(text: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in text.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

/// Structure-aware chunker preserving Markdown headings, code fences, and overlapping context.
pub fn chunk_text_smart(text: &str, max_chars: usize, overlap_chars: usize) -> Vec<TextChunk> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let target = max_chars.clamp(200, 4_000);
    let overlap = overlap_chars.min(target / 2);

    let mut chunks: Vec<TextChunk> = Vec::new();
    let mut cur_section = String::new();
    let mut cur_buf = String::new();
    let mut cur_start_line = 1usize;
    let mut in_fence = false;

    let flush_chunk = |chunks: &mut Vec<TextChunk>,
                       buf: &mut String,
                       section: &str,
                       start_line: usize,
                       end_line: usize,
                       keep_overlap: bool| {
        let body = buf.trim().to_string();
        if body.is_empty() {
            buf.clear();
            return;
        }
        let sec_label = if section.is_empty() {
            format!("L{start_line}-L{end_line}")
        } else {
            format!("{section} (L{start_line}-L{end_line})")
        };
        chunks.push(TextChunk {
            section: sec_label,
            content: body.clone(),
        });
        buf.clear();
        if keep_overlap && overlap > 0 {
            let chars: Vec<char> = body.chars().collect();
            if chars.len() > overlap {
                let tail: String = chars[chars.len() - overlap..].iter().collect();
                buf.push_str(tail.trim_start());
                if !buf.is_empty() {
                    buf.push('\n');
                }
            }
        }
    };

    let lines: Vec<&str> = normalized.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
        }

        // Flush on major Markdown heading outside code fences
        if !in_fence && (t.starts_with("# ") || t.starts_with("## ") || t.starts_with("### ")) {
            if cur_buf.chars().count() >= target / 4 {
                flush_chunk(
                    &mut chunks,
                    &mut cur_buf,
                    &cur_section,
                    cur_start_line,
                    line_no.saturating_sub(1).max(cur_start_line),
                    false,
                );
                cur_start_line = line_no;
            }
            cur_section = t.trim_start_matches('#').trim().chars().take(80).collect();
        }

        // Handle ultra-long single lines (minified files / long paragraphs)
        let line_chars = line.chars().count();
        if line_chars > target {
            if !cur_buf.is_empty() {
                flush_chunk(
                    &mut chunks,
                    &mut cur_buf,
                    &cur_section,
                    cur_start_line,
                    line_no.saturating_sub(1).max(cur_start_line),
                    false,
                );
            }
            let chars: Vec<char> = line.chars().collect();
            let step = (target - overlap).max(100);
            let mut pos = 0usize;
            while pos < chars.len() {
                let end = (pos + target).min(chars.len());
                let slice: String = chars[pos..end].iter().collect();
                let mut tmp = slice;
                flush_chunk(&mut chunks, &mut tmp, &cur_section, line_no, line_no, false);
                if end == chars.len() {
                    break;
                }
                pos += step;
            }
            cur_start_line = line_no + 1;
            continue;
        }

        if cur_buf.is_empty() {
            cur_start_line = line_no;
        }
        cur_buf.push_str(line);
        cur_buf.push('\n');

        let buf_len = cur_buf.chars().count();
        let good_break = !in_fence && (t.is_empty() || buf_len >= target);
        if buf_len >= target && (good_break || buf_len >= target + 300) {
            flush_chunk(
                &mut chunks,
                &mut cur_buf,
                &cur_section,
                cur_start_line,
                line_no,
                true,
            );
            cur_start_line = line_no.saturating_sub(2).max(1);
        }
    }

    if !cur_buf.trim().is_empty() {
        flush_chunk(
            &mut chunks,
            &mut cur_buf,
            &cur_section,
            cur_start_line,
            lines.len().max(cur_start_line),
            false,
        );
    }

    chunks
}

fn is_cjk_or_kana(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x309F // Hiragana
        | 0x30A0..=0x30FF // Katakana
        | 0x3400..=0x4DBF // CJK Ext A
        | 0x4E00..=0x9FFF // CJK Unified Ideographs
        | 0xF900..=0xFAFF // CJK Compatibility
        | 0xFF66..=0xFF9F // Halfwidth Katakana
    )
}

/// Extracts multilingual search features: ASCII words + snake/camel sub-tokens + Japanese/CJK 2-grams & 3-grams.
pub fn extract_hybrid_features(text: &str) -> HashMap<String, f32> {
    let mut tf: HashMap<String, f32> = HashMap::new();
    let lower = text.to_lowercase();

    let mut ascii_buf = String::new();
    let mut cjk_buf: Vec<char> = Vec::new();

    let flush_ascii = |buf: &mut String, tf: &mut HashMap<String, f32>| {
        if buf.len() >= 2 {
            *tf.entry(buf.clone()).or_insert(0.0) += 1.5;
            if buf.contains('_') || buf.contains('-') {
                for part in buf.split(['_', '-']).filter(|p| p.len() >= 2) {
                    *tf.entry(part.to_string()).or_insert(0.0) += 1.0;
                }
            }
        }
        buf.clear();
    };

    let flush_cjk = |buf: &mut Vec<char>, tf: &mut HashMap<String, f32>| {
        let n = buf.len();
        if n == 1 {
            let s: String = buf.iter().collect();
            *tf.entry(s).or_insert(0.0) += 0.6;
        } else if n >= 2 {
            for w in buf.windows(2) {
                let s: String = w.iter().collect();
                *tf.entry(s).or_insert(0.0) += 1.2;
            }
            if n >= 3 {
                for w in buf.windows(3) {
                    let s: String = w.iter().collect();
                    *tf.entry(s).or_insert(0.0) += 1.5;
                }
            }
        }
        buf.clear();
    };

    for ch in lower.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            if !cjk_buf.is_empty() {
                flush_cjk(&mut cjk_buf, &mut tf);
            }
            ascii_buf.push(ch);
        } else if is_cjk_or_kana(ch) {
            if !ascii_buf.is_empty() {
                flush_ascii(&mut ascii_buf, &mut tf);
            }
            cjk_buf.push(ch);
        } else {
            if !ascii_buf.is_empty() {
                flush_ascii(&mut ascii_buf, &mut tf);
            }
            if !cjk_buf.is_empty() {
                flush_cjk(&mut cjk_buf, &mut tf);
            }
        }
    }
    if !ascii_buf.is_empty() {
        flush_ascii(&mut ascii_buf, &mut tf);
    }
    if !cjk_buf.is_empty() {
        flush_cjk(&mut cjk_buf, &mut tf);
    }

    tf
}

fn fnv1a_u64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in s.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Computes a deterministic 256-dim L2-normalized feature-hashed vector (fast, zero-dependency, CJK + English).
pub fn embed_local_hybrid(text: &str) -> Vec<f32> {
    let mut vec = vec![0.0f32; LOCAL_HYBRID_DIM];
    let feats = extract_hybrid_features(text);
    if feats.is_empty() {
        return vec;
    }
    for (term, raw_tf) in feats {
        let weight = 1.0 + raw_tf.ln_1p();
        let h1 = fnv1a_u64(&term);
        let idx1 = (h1 as usize) % LOCAL_HYBRID_DIM;
        let sign1 = if (h1 >> 63) == 0 { 1.0f32 } else { -1.0f32 };
        vec[idx1] += sign1 * weight;

        // Second hash projection reduces hash collision variance
        let h2 = fnv1a_u64(&format!("#{term}"));
        let idx2 = (h2 as usize) % LOCAL_HYBRID_DIM;
        let sign2 = if (h2 >> 63) == 0 { 1.0f32 } else { -1.0f32 };
        vec[idx2] += sign2 * weight * 0.5;
    }
    let norm: f32 = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 1e-8 {
        for x in &mut vec {
            *x /= norm;
        }
    }
    vec
}

pub fn encode_f32_blob(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 4);
    for &v in vec {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

pub fn decode_f32_blob(blob: &[u8]) -> Vec<f32> {
    blob.as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect()
}

pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum::<f32>()
}

fn build_fts_query(raw: &str) -> Option<String> {
    let terms: Vec<String> = raw
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .map(str::trim)
        .filter(|t| t.chars().count() >= 2)
        .take(10)
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" OR "))
    }
}

impl AgentStore {
    /// Upserts a document and its chunks into the SQLite RAG store atomically.
    /// Skips re-chunking if `(source_uri, content_hash)` is unchanged and collection/title/tags match.
    pub fn rag_upsert_document(&self, input: RagDocInput) -> MemoryResult<RagIngestOutcome> {
        let collection = normalize_collection(Some(&input.collection));
        let source_type = match input.source_type.trim().to_ascii_lowercase().as_str() {
            "web" => "web".to_string(),
            "local_file" | "local" | "file" => "local_file".to_string(),
            _ => "note".to_string(),
        };
        let source_uri = input.source_uri.trim().to_string();
        let title = if input.title.trim().is_empty() {
            source_uri.clone()
        } else {
            input.title.trim().to_string()
        };
        let tags_json = serde_json::to_string(&input.tags)?;
        let hash = content_hash_hex(&input.content);
        let char_count = input.content.chars().count();
        let chunk_size = input.chunk_size.unwrap_or(DEFAULT_CHUNK_CHARS);
        let chunk_overlap = input.chunk_overlap.unwrap_or(DEFAULT_CHUNK_OVERLAP);
        let now = Utc::now().to_rfc3339();

        let chunks = chunk_text_smart(&input.content, chunk_size, chunk_overlap);
        let prepared_chunks: Vec<(usize, String, String, usize, Vec<u8>)> = chunks
            .into_iter()
            .enumerate()
            .map(|(idx, ch)| {
                let embed_input = format!("{}\n{}\n{}", title, ch.section, ch.content);
                let vec = embed_local_hybrid(&embed_input);
                let blob = encode_f32_blob(&vec);
                let tok = estimate_rough_tokens(&ch.content);
                (idx, ch.section, ch.content, tok, blob)
            })
            .collect();
        let chunk_count = prepared_chunks.len();

        self.with_retry("rag_upsert_document", |conn| {
            let existing: Option<(i64, String, String, String, usize)> = conn
                .query_row(
                    "SELECT id, content_hash, collection, title, chunk_count
                     FROM rag_documents WHERE source_uri = ?1",
                    params![source_uri],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get::<_, i64>(4)? as usize,
                        ))
                    },
                )
                .optional()?;

            if let Some((doc_id, old_hash, old_col, old_title, old_chunks)) = existing {
                if old_hash == hash && old_col == collection && old_title == title {
                    return Ok(RagIngestOutcome {
                        doc_id,
                        collection: collection.clone(),
                        source_uri: source_uri.clone(),
                        title: title.clone(),
                        status: "unchanged".into(),
                        chunk_count: old_chunks,
                        char_count,
                    });
                }
                let tx = conn.transaction()?;
                tx.execute(
                    "UPDATE rag_documents
                     SET collection = ?1, source_type = ?2, title = ?3, tags_json = ?4,
                         content_hash = ?5, char_count = ?6, chunk_count = ?7, updated_at = ?8
                     WHERE id = ?9",
                    params![
                        collection,
                        source_type,
                        title,
                        tags_json,
                        hash,
                        char_count as i64,
                        chunk_count as i64,
                        now,
                        doc_id
                    ],
                )?;
                tx.execute("DELETE FROM rag_chunks WHERE doc_id = ?1", params![doc_id])?;
                for (idx, section, content, tok, blob) in &prepared_chunks {
                    tx.execute(
                        "INSERT INTO rag_chunks(doc_id, chunk_index, section, content, token_estimate, embedding_blob, embedding_dim, embedding_model)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        params![
                            doc_id,
                            *idx as i64,
                            section,
                            content,
                            *tok as i64,
                            blob,
                            LOCAL_HYBRID_DIM as i64,
                            LOCAL_HYBRID_MODEL
                        ],
                    )?;
                }
                tx.commit()?;
                return Ok(RagIngestOutcome {
                    doc_id,
                    collection: collection.clone(),
                    source_uri: source_uri.clone(),
                    title: title.clone(),
                    status: "updated".into(),
                    chunk_count,
                    char_count,
                });
            }

            let tx = conn.transaction()?;
            tx.execute(
                "INSERT INTO rag_documents(collection, source_type, source_uri, title, tags_json, content_hash, char_count, chunk_count, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
                params![
                    collection,
                    source_type,
                    source_uri,
                    title,
                    tags_json,
                    hash,
                    char_count as i64,
                    chunk_count as i64,
                    now
                ],
            )?;
            let doc_id = tx.last_insert_rowid();
            for (idx, section, content, tok, blob) in &prepared_chunks {
                tx.execute(
                    "INSERT INTO rag_chunks(doc_id, chunk_index, section, content, token_estimate, embedding_blob, embedding_dim, embedding_model)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        doc_id,
                        *idx as i64,
                        section,
                        content,
                        *tok as i64,
                        blob,
                        LOCAL_HYBRID_DIM as i64,
                        LOCAL_HYBRID_MODEL
                    ],
                )?;
            }
            tx.commit()?;
            Ok(RagIngestOutcome {
                doc_id,
                collection: collection.clone(),
                source_uri: source_uri.clone(),
                title: title.clone(),
                status: "created".into(),
                chunk_count,
                char_count,
            })
        })
    }

    /// Hybrid retrieval combining SQLite FTS5 BM25 + 256-dim CJK/English cosine similarity + phrase/title boost.
    pub fn rag_search(
        &self,
        query: &str,
        collection: Option<&str>,
        source_type: Option<&str>,
        top_k: usize,
    ) -> MemoryResult<Vec<RagSearchHit>> {
        let q = query.trim();
        if q.is_empty() || top_k == 0 {
            return Ok(Vec::new());
        }
        let col_filter = collection
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| normalize_collection(Some(s)));
        let src_filter = source_type
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());

        let q_lower = q.to_lowercase();
        let q_vec = embed_local_hybrid(q);
        let q_feats: HashSet<String> = extract_hybrid_features(q).into_keys().collect();
        let fts_q = build_fts_query(q);

        self.with_retry("rag_search", |conn| {
            // Stage 1: FTS5 BM25 candidate scores
            let mut bm25_scores: HashMap<i64, f32> = HashMap::new();
            if let Some(ref fq) = fts_q {
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT c.id, bm25(rag_chunks_fts) AS rank
                     FROM rag_chunks_fts f
                     JOIN rag_chunks c ON c.id = f.rowid
                     JOIN rag_documents d ON d.id = c.doc_id
                     WHERE rag_chunks_fts MATCH ?1
                       AND (?2 IS NULL OR d.collection = ?2)
                       AND (?3 IS NULL OR d.source_type = ?3)
                     ORDER BY rank ASC
                     LIMIT 80",
                ) {
                    if let Ok(rows) = stmt.query_map(params![fq, col_filter, src_filter], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))
                    }) {
                        for row in rows.flatten() {
                            // SQLite bm25 returns negative numbers where more negative is better
                            let norm = (1.0 / (1.0 + (-row.1).max(0.0).recip())).min(1.0) as f32;
                            bm25_scores.insert(row.0, norm);
                        }
                    }
                }
            }

            // Stage 2: Scan candidate chunk vectors (fast in-memory dot product for up to several thousand chunks)
            let mut stmt = conn.prepare(
                "SELECT c.id, c.doc_id, d.collection, d.source_type, d.source_uri, d.title,
                        c.section, c.chunk_index, c.content, c.token_estimate, c.embedding_blob
                 FROM rag_chunks c
                 JOIN rag_documents d ON d.id = c.doc_id
                 WHERE (?1 IS NULL OR d.collection = ?1)
                   AND (?2 IS NULL OR d.source_type = ?2)
                 ORDER BY d.updated_at DESC, c.id DESC
                 LIMIT 6000",
            )?;

            let rows = stmt.query_map(params![col_filter, src_filter], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, i64>(7)? as usize,
                    r.get::<_, String>(8)?,
                    r.get::<_, i64>(9)? as usize,
                    r.get::<_, Option<Vec<u8>>>(10)?,
                ))
            })?;

            let mut hits: Vec<RagSearchHit> = Vec::new();
            for row in rows {
                let (
                    chunk_id,
                    doc_id,
                    col,
                    src_type,
                    src_uri,
                    title,
                    section,
                    chunk_index,
                    content,
                    token_estimate,
                    blob_opt,
                ) = row?;

                let vec_sim = blob_opt
                    .as_deref()
                    .map(|b| cosine_similarity(&q_vec, &decode_f32_blob(b)).max(0.0))
                    .unwrap_or(0.0);
                let bm25 = bm25_scores.get(&chunk_id).copied().unwrap_or(0.0);

                let content_lc = content.to_lowercase();
                let title_lc = title.to_lowercase();
                let exact_phrase_boost = if content_lc.contains(&q_lower) {
                    0.35
                } else {
                    0.0
                };
                let title_boost = if title_lc.contains(&q_lower) {
                    0.20
                } else {
                    0.0
                };

                // Feature recall ratio (helps pinpoint exact Japanese n-grams when cosine has noise)
                let mut overlap_boost = 0.0f32;
                if !q_feats.is_empty() && (vec_sim > 0.08 || bm25 > 0.0 || exact_phrase_boost > 0.0)
                {
                    let matched = q_feats
                        .iter()
                        .filter(|f| {
                            content_lc.contains(f.as_str()) || title_lc.contains(f.as_str())
                        })
                        .count();
                    overlap_boost = (matched as f32 / q_feats.len() as f32) * 0.35;
                }

                let score = (vec_sim * 0.55)
                    + (bm25 * 0.30)
                    + overlap_boost
                    + exact_phrase_boost
                    + title_boost;

                if score >= 0.12 {
                    hits.push(RagSearchHit {
                        chunk_id,
                        doc_id,
                        collection: col,
                        source_type: src_type,
                        source_uri: src_uri,
                        title,
                        section,
                        chunk_index,
                        content,
                        token_estimate,
                        score,
                    });
                }
            }

            hits.sort_by(|a, b| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.chunk_id.cmp(&b.chunk_id))
            });
            hits.truncate(top_k);
            Ok(hits)
        })
    }

    /// Formats top RAG hits within a strict token budget for automatic system prompt augmentation.
    pub fn rag_context_within_budget(
        &self,
        query: &str,
        collection: Option<&str>,
        max_tokens: usize,
        min_score: f32,
    ) -> MemoryResult<Vec<RagSearchHit>> {
        if max_tokens == 0 {
            return Ok(Vec::new());
        }
        let candidates = self.rag_search(query, collection, None, 8)?;
        let mut selected = Vec::new();
        let mut used = 0usize;
        for hit in candidates {
            if hit.score < min_score {
                continue;
            }
            let cost = hit.token_estimate.max(20) + 24;
            if used + cost > max_tokens && !selected.is_empty() {
                break;
            }
            used += cost;
            selected.push(hit);
            if selected.len() >= 4 {
                break;
            }
        }
        Ok(selected)
    }

    pub fn rag_list_documents(
        &self,
        collection: Option<&str>,
        limit: usize,
    ) -> MemoryResult<Vec<RagDocument>> {
        let col_filter = collection
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| normalize_collection(Some(s)));
        self.with_retry("rag_list_documents", |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, collection, source_type, source_uri, title, tags_json,
                        content_hash, char_count, chunk_count, created_at, updated_at
                 FROM rag_documents
                 WHERE (?1 IS NULL OR collection = ?1)
                 ORDER BY updated_at DESC, id DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![col_filter, limit as i64], |r| {
                let tags_json: String = r.get(5)?;
                Ok(RagDocument {
                    id: r.get(0)?,
                    collection: r.get(1)?,
                    source_type: r.get(2)?,
                    source_uri: r.get(3)?,
                    title: r.get(4)?,
                    tags: serde_json::from_str(&tags_json).unwrap_or_default(),
                    content_hash: r.get(6)?,
                    char_count: r.get::<_, i64>(7)? as usize,
                    chunk_count: r.get::<_, i64>(8)? as usize,
                    created_at: r.get(9)?,
                    updated_at: r.get(10)?,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
    }

    pub fn rag_get_document(
        &self,
        doc_id: i64,
    ) -> MemoryResult<Option<(RagDocument, Vec<String>)>> {
        self.with_retry("rag_get_document", |conn| {
            let doc: Option<RagDocument> = conn
                .query_row(
                    "SELECT id, collection, source_type, source_uri, title, tags_json,
                            content_hash, char_count, chunk_count, created_at, updated_at
                     FROM rag_documents WHERE id = ?1",
                    params![doc_id],
                    |r| {
                        let tags_json: String = r.get(5)?;
                        Ok(RagDocument {
                            id: r.get(0)?,
                            collection: r.get(1)?,
                            source_type: r.get(2)?,
                            source_uri: r.get(3)?,
                            title: r.get(4)?,
                            tags: serde_json::from_str(&tags_json).unwrap_or_default(),
                            content_hash: r.get(6)?,
                            char_count: r.get::<_, i64>(7)? as usize,
                            chunk_count: r.get::<_, i64>(8)? as usize,
                            created_at: r.get(9)?,
                            updated_at: r.get(10)?,
                        })
                    },
                )
                .optional()?;
            let Some(doc) = doc else {
                return Ok(None);
            };
            let mut stmt = conn.prepare(
                "SELECT section, content FROM rag_chunks WHERE doc_id = ?1 ORDER BY chunk_index ASC",
            )?;
            let rows = stmt.query_map(params![doc_id], |r| {
                let sec: String = r.get(0)?;
                let body: String = r.get(1)?;
                Ok(if sec.is_empty() {
                    body
                } else {
                    format!("[{sec}]\n{body}")
                })
            })?;
            let mut chunks = Vec::new();
            for r in rows {
                chunks.push(r?);
            }
            Ok(Some((doc, chunks)))
        })
    }

    pub fn rag_delete_document(&self, doc_id: i64) -> MemoryResult<bool> {
        self.with_retry("rag_delete_document", |conn| {
            let n = conn.execute("DELETE FROM rag_documents WHERE id = ?1", params![doc_id])?;
            Ok(n > 0)
        })
    }

    pub fn rag_delete_collection(&self, collection: &str) -> MemoryResult<usize> {
        let col = normalize_collection(Some(collection));
        self.with_retry("rag_delete_collection", |conn| {
            let n = conn.execute(
                "DELETE FROM rag_documents WHERE collection = ?1",
                params![col],
            )?;
            Ok(n)
        })
    }

    pub fn rag_stats(&self) -> MemoryResult<RagStats> {
        self.with_retry("rag_stats", |conn| {
            let mut stmt = conn.prepare(
                "SELECT collection, COUNT(*), COALESCE(SUM(chunk_count), 0), COALESCE(SUM(char_count), 0)
                 FROM rag_documents
                 GROUP BY collection
                 ORDER BY COUNT(*) DESC, collection ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(RagCollectionStat {
                    collection: r.get(0)?,
                    document_count: r.get::<_, i64>(1)? as usize,
                    chunk_count: r.get::<_, i64>(2)? as usize,
                    char_count: r.get::<_, i64>(3)? as usize,
                })
            })?;
            let mut collections = Vec::new();
            let mut document_count = 0usize;
            let mut chunk_count = 0usize;
            let mut total_chars = 0usize;
            for r in rows {
                let item = r?;
                document_count += item.document_count;
                chunk_count += item.chunk_count;
                total_chars += item.char_count;
                collections.push(item);
            }
            Ok(RagStats {
                document_count,
                chunk_count,
                total_chars,
                collections,
            })
        })
    }

    pub fn rag_document_count(&self) -> MemoryResult<usize> {
        self.with_retry("rag_document_count", |conn| {
            let cnt: i64 =
                conn.query_row("SELECT COUNT(*) FROM rag_documents", [], |r| r.get(0))?;
            Ok(cnt.max(0) as usize)
        })
    }

    /// Exports learned RAG chunks as chat-SFT JSONL compatible with external LoRA/QLoRA training.
    pub fn rag_export_sft_jsonl(&self, collection: Option<&str>) -> MemoryResult<String> {
        let col_filter = collection
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| normalize_collection(Some(s)));
        let records: Vec<serde_json::Value> = self.with_retry("rag_export_sft_jsonl", |conn| {
            let mut stmt = conn.prepare(
                "SELECT d.collection, d.title, d.source_uri, c.section, c.content
                 FROM rag_chunks c
                 JOIN rag_documents d ON d.id = c.doc_id
                 WHERE (?1 IS NULL OR d.collection = ?1)
                 ORDER BY d.id ASC, c.chunk_index ASC",
            )?;
            let rows = stmt.query_map(params![col_filter], |r| {
                let col: String = r.get(0)?;
                let title: String = r.get(1)?;
                let uri: String = r.get(2)?;
                let section: String = r.get(3)?;
                let content: String = r.get(4)?;
                Ok(serde_json::json!({
                    "messages": [
                        {
                            "role": "system",
                            "content": "あなたは提供されたローカル知識ベースの内容に基づいて正確に回答するアシスタントです。"
                        },
                        {
                            "role": "user",
                            "content": format!("「{title}」（{section}）の内容を説明してください。")
                        },
                        {
                            "role": "assistant",
                            "content": content
                        }
                    ],
                    "meta": {
                        "collection": col,
                        "source_uri": uri,
                        "title": title,
                        "section": section
                    }
                }))
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })?;
        let mut lines = Vec::with_capacity(records.len());
        for rec in &records {
            lines.push(serde_json::to_string(rec)?);
        }
        if lines.is_empty() {
            Ok(String::new())
        } else {
            Ok(format!("{}\n", lines.join("\n")))
        }
    }
}
