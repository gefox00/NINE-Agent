//! Web & Local Research + RAG Accumulation & Hybrid Retrieval Tools (`ToolCategory::Research`).
//!
//! Provides 6 composable native Rust tools:
//! - `web_search`: Live internet search (DuckDuckGo HTML + Wikipedia API fallback; zero API keys)
//! - `rag_ingest_local`: Recursively scan & index local files/directories into SQLite RAG
//! - `rag_ingest_web`: Fetch & index web pages (optional same-host link crawl) into SQLite RAG
//! - `rag_research`: End-to-end topic research combining local + web discovery, RAG ingestion, and hybrid retrieval
//! - `rag_search`: Hybrid BM25 + Japanese/English vector cosine search across accumulated RAG knowledge
//! - `rag_manage`: Inspect stats/collections/documents, add notes, or delete documents/collections.

use crate::{AgentTool, ToolContext};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use ignore::WalkBuilder;
use nine_memory::rag::{extract_hybrid_features, normalize_collection};
use nine_memory::RagDocInput;
use nine_protocol::{SideEffectClass, ToolCategory, ToolOutput, ToolRisk};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const DEFAULT_EXTENSIONS: &[&str] = &[
    "md", "markdown", "txt", "rst", "adoc", "rs", "py", "js", "ts", "tsx", "jsx", "html", "htm",
    "css", "json", "toml", "yaml", "yml", "xml", "c", "cc", "cpp", "h", "hpp", "cu", "cuh", "go",
    "java", "kt", "cs", "sh", "ps1", "bat", "cmd", "sql", "csv", "scad", "ini", "cfg", "conf",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

#[derive(Debug, Clone)]
pub struct ExtractedWebPage {
    pub url: String,
    pub title: String,
    pub text: String,
    pub links: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct LocalIngestOptions {
    pub collection: String,
    pub extensions: Vec<String>,
    pub max_files: usize,
    pub max_file_bytes: usize,
    pub tags: Vec<String>,
    pub chunk_size: Option<usize>,
    /// Optional topic query: when set on a directory scan, scores and prioritizes relevant files.
    pub relevance_query: Option<String>,
}

impl Default for LocalIngestOptions {
    fn default() -> Self {
        Self {
            collection: "default".into(),
            extensions: DEFAULT_EXTENSIONS.iter().map(|s| s.to_string()).collect(),
            max_files: 80,
            max_file_bytes: 512_000,
            tags: Vec::new(),
            chunk_size: None,
            relevance_query: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalIngestReport {
    pub collection: String,
    pub root: String,
    pub scanned_files: usize,
    pub created: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub skipped: usize,
    pub total_chunks: usize,
    pub documents: Vec<Value>,
}

#[derive(Debug, Clone)]
pub struct WebIngestOptions {
    pub collection: String,
    pub tags: Vec<String>,
    pub follow_links: bool,
    pub max_pages: usize,
    pub max_chars_per_page: usize,
    pub chunk_size: Option<usize>,
}

impl Default for WebIngestOptions {
    fn default() -> Self {
        Self {
            collection: "default".into(),
            tags: Vec::new(),
            follow_links: false,
            max_pages: 5,
            max_chars_per_page: 40_000,
            chunk_size: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebIngestReport {
    pub collection: String,
    pub created: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub failed: usize,
    pub total_chunks: usize,
    pub documents: Vec<Value>,
    pub errors: Vec<String>,
}

// ---------- HTML Cleaning, Entity Decoding, & URL Helpers ----------

pub fn decode_html_entities(input: &str) -> String {
    let mut s = input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ");
    if let Ok(re_num) = Regex::new(r"&#(\d+);") {
        s = re_num
            .replace_all(&s, |caps: &regex::Captures<'_>| {
                caps.get(1)
                    .and_then(|m| m.as_str().parse::<u32>().ok())
                    .and_then(char::from_u32)
                    .map(|c| c.to_string())
                    .unwrap_or_default()
            })
            .into_owned();
    }
    if let Ok(re_hex) = Regex::new(r"&#[xX]([0-9a-fA-F]+);") {
        s = re_hex
            .replace_all(&s, |caps: &regex::Captures<'_>| {
                caps.get(1)
                    .and_then(|m| u32::from_str_radix(m.as_str(), 16).ok())
                    .and_then(char::from_u32)
                    .map(|c| c.to_string())
                    .unwrap_or_default()
            })
            .into_owned();
    }
    s
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn url_origin(url: &str) -> Option<(String, String)> {
    let scheme_end = url.find("://")?;
    let scheme = &url[..scheme_end];
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let rest = &url[scheme_end + 3..];
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..host_end];
    if host.is_empty() {
        return None;
    }
    Some((format!("{scheme}://{host}"), host.to_ascii_lowercase()))
}

fn resolve_relative_url(base_url: &str, href: &str) -> Option<String> {
    let h = href.trim();
    if h.is_empty()
        || h.starts_with('#')
        || h.starts_with("javascript:")
        || h.starts_with("mailto:")
        || h.starts_with("data:")
    {
        return None;
    }
    if h.starts_with("http://") || h.starts_with("https://") {
        return Some(h.split('#').next().unwrap_or(h).to_string());
    }
    let (origin, _) = url_origin(base_url)?;
    if h.starts_with("//") {
        let scheme = base_url.split("://").next().unwrap_or("https");
        return Some(format!("{scheme}:{}", h.split('#').next().unwrap_or(h)));
    }
    if h.starts_with('/') {
        return Some(format!("{origin}{}", h.split('#').next().unwrap_or(h)));
    }
    let base_no_q = base_url.split(['?', '#']).next().unwrap_or(base_url);
    let dir = match base_no_q.rfind('/') {
        Some(pos) if pos >= origin.len() => &base_no_q[..=pos],
        _ => return Some(format!("{origin}/{}", h.split('#').next().unwrap_or(h))),
    };
    Some(format!("{dir}{}", h.split('#').next().unwrap_or(h)))
}

/// Converts HTML into structured Markdown-like text preserving headings and paragraph boundaries.
pub fn extract_structured_html(html: &str, base_url: &str, max_chars: usize) -> ExtractedWebPage {
    let title = Regex::new(r"(?is)<title[^>]*>(.*?)</title>")
        .ok()
        .and_then(|re| re.captures(html))
        .and_then(|c| c.get(1))
        .map(|m| {
            decode_html_entities(m.as_str())
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();

    // Collect links before stripping tags
    let mut links = Vec::new();
    let mut seen_links = HashSet::new();
    if let Ok(re_a) = Regex::new(r#"(?is)<a\s+[^>]*href\s*=\s*["']([^"']+)["']"#) {
        for cap in re_a.captures_iter(html) {
            if let Some(href) = cap.get(1).map(|m| decode_html_entities(m.as_str())) {
                if let Some(abs) = resolve_relative_url(base_url, &href) {
                    if seen_links.insert(abs.clone()) {
                        links.push(abs);
                    }
                }
            }
        }
    }

    let mut work = html.to_string();
    for tag in [
        "script", "style", "noscript", "svg", "template", "nav", "footer", "aside", "form",
    ] {
        if let Ok(re) = Regex::new(&format!(r"(?is)<{tag}\b[^>]*>.*?</{tag}>")) {
            work = re.replace_all(&work, "\n").into_owned();
        }
    }
    // Preserve heading hierarchy for smart RAG chunking
    for (lvl, prefix) in [(1, "# "), (2, "## "), (3, "### "), (4, "#### ")] {
        if let Ok(re) = Regex::new(&format!(r"(?is)<h{lvl}\b[^>]*>(.*?)</h{lvl}>")) {
            work = re
                .replace_all(&work, |caps: &regex::Captures<'_>| {
                    let inner = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                    format!("\n\n{prefix}{inner}\n\n")
                })
                .into_owned();
        }
    }
    // Turn block boundaries into newlines
    if let Ok(re_blk) = Regex::new(
        r"(?is)</?(?:p|div|section|article|main|li|tr|br|hr|blockquote|pre|dt|dd)\b[^>]*>",
    ) {
        work = re_blk.replace_all(&work, "\n").into_owned();
    }
    if let Ok(re_tags) = Regex::new(r"(?s)<[^>]+>") {
        work = re_tags.replace_all(&work, " ").into_owned();
    }
    work = decode_html_entities(&work);

    // Clean up whitespace while preserving line/heading structure
    let mut cleaned_lines = Vec::new();
    let mut prev_blank = true;
    for raw_line in work.lines() {
        let collapsed = raw_line.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            if !prev_blank {
                cleaned_lines.push(String::new());
                prev_blank = true;
            }
        } else {
            cleaned_lines.push(collapsed);
            prev_blank = false;
        }
    }
    let joined = cleaned_lines.join("\n").trim().to_string();
    let clipped: String = joined.chars().take(max_chars).collect();

    ExtractedWebPage {
        url: base_url.to_string(),
        title: if title.is_empty() {
            base_url.to_string()
        } else {
            title
        },
        text: clipped,
        links,
    }
}

fn build_http_client(timeout_secs: u64) -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent("NINE-Agent/0.3 (local research agent)")
        .timeout(Duration::from_secs(timeout_secs))
        .redirect(reqwest::redirect::Policy::limited(6))
        .build()?)
}

pub async fn fetch_and_extract_web_page(
    url: &str,
    max_chars: usize,
    cancel: CancellationToken,
) -> Result<ExtractedWebPage> {
    let trimmed = url.trim();
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return Err(anyhow!(
            "Only http:// and https:// URLs are supported (got '{trimmed}')"
        ));
    }
    let client = build_http_client(25)?;
    let resp = tokio::select! {
        _ = cancel.cancelled() => return Err(anyhow!("Web fetch cancelled")),
        res = client.get(trimmed).send() => res?,
    };
    let status = resp.status();
    if !status.is_success() {
        return Err(anyhow!("HTTP {status} for {trimmed}"));
    }
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let final_url = resp.url().to_string();
    let is_pdf = content_type.contains("application/pdf")
        || final_url
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .ends_with(".pdf");
    if is_pdf {
        let bytes = tokio::select! {
            _ = cancel.cancelled() => return Err(anyhow!("Web fetch cancelled")),
            res = resp.bytes() => res?,
        };
        if bytes.len() > 16 * 1024 * 1024 {
            return Err(anyhow!(
                "PDF exceeds 16 MiB fetch limit ({} bytes)",
                bytes.len()
            ));
        }
        let fname = final_url
            .rsplit('/')
            .next()
            .and_then(|s| s.split('?').next())
            .filter(|s| !s.is_empty())
            .unwrap_or("document.pdf")
            .to_string();
        let rep = crate::file_intel::analyze_file_bytes(&fname, &bytes, Some("application/pdf"));
        return Ok(ExtractedWebPage {
            url: final_url,
            title: fname,
            text: rep.text_extracted.chars().take(max_chars).collect(),
            links: Vec::new(),
        });
    }

    let body = tokio::select! {
        _ = cancel.cancelled() => return Err(anyhow!("Web fetch cancelled")),
        res = resp.text() => res?,
    };

    if content_type.contains("text/plain")
        || content_type.contains("text/markdown")
        || content_type.contains("application/json")
    {
        let title = final_url
            .rsplit('/')
            .find(|s| !s.is_empty())
            .unwrap_or(&final_url)
            .to_string();
        return Ok(ExtractedWebPage {
            url: final_url,
            title,
            text: body.chars().take(max_chars).collect(),
            links: Vec::new(),
        });
    }

    Ok(extract_structured_html(&body, &final_url, max_chars))
}

fn unwrap_ddg_redirect(href: &str) -> String {
    let decoded_ent = decode_html_entities(href);
    if let Some(pos) = decoded_ent.find("uddg=") {
        let rest = &decoded_ent[pos + 5..];
        let encoded = rest.split('&').next().unwrap_or(rest);
        let unwrapped = percent_decode(encoded);
        if unwrapped.starts_with("http://") || unwrapped.starts_with("https://") {
            return unwrapped;
        }
    }
    if decoded_ent.starts_with("//") {
        return format!("https:{decoded_ent}");
    }
    decoded_ent
}

/// Parses DuckDuckGo HTML search response into structured `(title, url, snippet)` results.
pub fn parse_ddg_html_results(html: &str, max_results: usize) -> Vec<WebSearchResult> {
    let mut results = Vec::new();
    let Ok(re_link) =
        Regex::new(r#"(?is)<a[^>]*class="[^"]*result__a[^"]*"[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#)
    else {
        return results;
    };
    let re_snip = Regex::new(
        r#"(?is)<(?:a|div|span)[^>]*class="[^"]*result__snippet[^"]*"[^>]*>(.*?)</(?:a|div|span)>"#,
    )
    .ok();
    let re_tags = Regex::new(r"(?s)<[^>]+>").ok();

    let strip = |raw: &str| -> String {
        let no_tags = re_tags
            .as_ref()
            .map(|r| r.replace_all(raw, " ").into_owned())
            .unwrap_or_else(|| raw.to_string());
        decode_html_entities(&no_tags)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };

    let snippets: Vec<String> = re_snip
        .as_ref()
        .map(|re| {
            re.captures_iter(html)
                .filter_map(|c| c.get(1).map(|m| strip(m.as_str())))
                .collect()
        })
        .unwrap_or_default();

    let mut seen = HashSet::new();
    for (idx, cap) in re_link.captures_iter(html).enumerate() {
        if results.len() >= max_results {
            break;
        }
        let href = cap.get(1).map(|m| m.as_str()).unwrap_or("");
        let title = cap.get(2).map(|m| strip(m.as_str())).unwrap_or_default();
        let url = unwrap_ddg_redirect(href);
        if (!url.starts_with("http://") && !url.starts_with("https://"))
            || url.contains("duckduckgo.com/y.js")
            || !seen.insert(url.clone())
        {
            continue;
        }
        let snippet = snippets.get(idx).cloned().unwrap_or_default();
        results.push(WebSearchResult {
            title: if title.is_empty() { url.clone() } else { title },
            url,
            snippet,
        });
    }
    results
}

pub async fn search_web_results(
    query: &str,
    max_results: usize,
    region: Option<&str>,
    cancel: CancellationToken,
) -> Result<(Vec<WebSearchResult>, String)> {
    let mut req = crate::web_search::SearchRequest::new(query, max_results);
    req.region = region.map(str::to_string);
    let resp = crate::web_search::global_search_router()
        .search(req, cancel)
        .await;
    if !resp.ok {
        return Err(anyhow!(
            "{}",
            resp.error
                .unwrap_or_else(|| "All search providers failed".into())
        ));
    }
    let out = resp
        .results
        .into_iter()
        .map(|r| WebSearchResult {
            title: r.title,
            url: r.url,
            snippet: r.snippet,
        })
        .collect();
    Ok((out, resp.primary_provider))
}

// ---------- Local & Web Ingestion Pipelines ----------

fn is_probably_text(bytes: &[u8]) -> bool {
    let sample = &bytes[..bytes.len().min(4096)];
    !sample.contains(&0u8)
}

fn extension_allowed(path: &Path, allowed: &HashSet<String>) -> bool {
    if allowed.is_empty() {
        return true;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| allowed.contains(&e.to_ascii_lowercase()))
        .unwrap_or(false)
}

fn compute_local_relevance(rel_path: &str, text: &str, query: &str) -> f32 {
    let q_lc = query.to_lowercase();
    let q_feats: HashSet<String> = extract_hybrid_features(query).into_keys().collect();
    if q_feats.is_empty() {
        return 1.0;
    }
    let path_lc = rel_path.to_lowercase();
    let text_sample: String = text.chars().take(12_000).collect::<String>().to_lowercase();
    let mut score = 0.0f32;
    if path_lc.contains(&q_lc) {
        score += 2.0;
    }
    if text_sample.contains(&q_lc) {
        score += 1.5;
    }
    let matched = q_feats
        .iter()
        .filter(|f| path_lc.contains(f.as_str()) || text_sample.contains(f.as_str()))
        .count();
    score += (matched as f32) / (q_feats.len() as f32);
    score
}

pub fn ingest_local_path(
    ctx: &ToolContext,
    raw_path: &str,
    opts: LocalIngestOptions,
    cancel: &CancellationToken,
) -> Result<LocalIngestReport> {
    let target = ctx.resolve_path(raw_path, false)?;
    if !target.exists() {
        return Err(anyhow!("Path '{}' does not exist", target.display()));
    }

    let collection = normalize_collection(Some(&opts.collection));
    let allowed_exts: HashSet<String> = opts
        .extensions
        .iter()
        .map(|e| e.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|e| !e.is_empty())
        .collect();
    let max_files = opts.max_files.clamp(1, 500);
    let max_bytes = opts.max_file_bytes.clamp(1_024, 4_000_000);

    let mut candidate_files: Vec<PathBuf> = Vec::new();
    if target.is_file() {
        candidate_files.push(target.clone());
    } else {
        let mut wb = WalkBuilder::new(&target);
        wb.hidden(true).git_ignore(true).max_depth(Some(10));
        for entry in wb.build().flatten() {
            if cancel.is_cancelled() {
                return Err(anyhow!("Local RAG ingestion cancelled"));
            }
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let p_str = p.to_string_lossy().to_ascii_lowercase();
            if p_str.contains("\\.git\\")
                || p_str.contains("/.git/")
                || p_str.contains("\\target\\")
                || p_str.contains("\\node_modules\\")
                || p_str.contains("\\.nine-agent\\")
            {
                continue;
            }
            if !extension_allowed(p, &allowed_exts) {
                continue;
            }
            candidate_files.push(p.to_path_buf());
            if candidate_files.len() >= 1500 {
                break;
            }
        }
    }

    let mut scored_files: Vec<(f32, PathBuf, String, String)> = Vec::new();
    let mut skipped = 0usize;
    let scanned_files = candidate_files.len();

    for path in candidate_files {
        if cancel.is_cancelled() {
            return Err(anyhow!("Local RAG ingestion cancelled"));
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            skipped += 1;
            continue;
        };
        if meta.len() == 0 || meta.len() as usize > max_bytes {
            skipped += 1;
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        let fname = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| path.to_string_lossy().to_string());
        let (title, body) = if matches!(
            ext.as_str(),
            ".pdf" | ".docx" | ".xlsx" | ".pptx" | "pdf" | "docx" | "xlsx" | "pptx"
        ) {
            let Ok(bytes) = std::fs::read(&path) else {
                skipped += 1;
                continue;
            };
            let rep = crate::file_intel::analyze_file_bytes(&fname, &bytes, None);
            if rep.text_extracted.trim().is_empty() {
                skipped += 1;
                continue;
            }
            (fname, rep.text_extracted)
        } else {
            let bytes = match std::fs::read(&path) {
                Ok(b) if is_probably_text(&b) => b,
                _ => {
                    skipped += 1;
                    continue;
                }
            };
            let raw_text = String::from_utf8_lossy(&bytes).into_owned();
            if ext == "html" || ext == "htm" {
                let ex = extract_structured_html(&raw_text, &path.to_string_lossy(), 80_000);
                (ex.title, ex.text)
            } else {
                (fname, raw_text)
            }
        };
        if body.trim().is_empty() {
            skipped += 1;
            continue;
        }

        let rel_uri = path
            .strip_prefix(&ctx.workspace)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");

        let rel_score = match opts
            .relevance_query
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            Some(q) => compute_local_relevance(&rel_uri, &body, q),
            None => 1.0,
        };
        if opts.relevance_query.is_some() && rel_score < 0.20 {
            skipped += 1;
            continue;
        }
        scored_files.push((rel_score, path, format!("{rel_uri}::{title}"), body));
    }

    if opts.relevance_query.is_some() {
        scored_files.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    }
    scored_files.truncate(max_files);

    let mut created = 0usize;
    let mut updated = 0usize;
    let mut unchanged = 0usize;
    let mut total_chunks = 0usize;
    let mut documents = Vec::new();

    for (_, path, uri_title, body) in scored_files {
        let (rel_uri, title) = uri_title
            .split_once("::")
            .map(|(u, t)| (u.to_string(), t.to_string()))
            .unwrap_or_else(|| (path.to_string_lossy().to_string(), "file".into()));
        let outcome = ctx.store.rag_upsert_document(RagDocInput {
            collection: collection.clone(),
            source_type: "local_file".into(),
            source_uri: rel_uri,
            title,
            content: body,
            tags: opts.tags.clone(),
            chunk_size: opts.chunk_size,
            chunk_overlap: None,
        })?;
        match outcome.status.as_str() {
            "created" => created += 1,
            "updated" => updated += 1,
            _ => unchanged += 1,
        }
        total_chunks += outcome.chunk_count;
        if documents.len() < 40 {
            documents.push(json!({
                "doc_id": outcome.doc_id,
                "source_uri": outcome.source_uri,
                "status": outcome.status,
                "chunks": outcome.chunk_count,
            }));
        }
    }

    Ok(LocalIngestReport {
        collection,
        root: target.to_string_lossy().to_string(),
        scanned_files,
        created,
        updated,
        unchanged,
        skipped,
        total_chunks,
        documents,
    })
}

pub async fn ingest_web_urls(
    ctx: &ToolContext,
    urls: &[String],
    opts: WebIngestOptions,
    cancel: CancellationToken,
) -> Result<WebIngestReport> {
    let collection = normalize_collection(Some(&opts.collection));
    let max_pages = opts.max_pages.clamp(1, 15);
    let max_chars = opts.max_chars_per_page.clamp(2_000, 120_000);

    let mut queue: VecDeque<String> = VecDeque::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut allowed_hosts: HashSet<String> = HashSet::new();

    for u in urls {
        let t = u.trim().to_string();
        if !t.is_empty() && visited.insert(t.clone()) {
            if let Some((_, host)) = url_origin(&t) {
                allowed_hosts.insert(host);
            }
            queue.push_back(t);
        }
    }

    let mut created = 0usize;
    let mut updated = 0usize;
    let mut unchanged = 0usize;
    let mut failed = 0usize;
    let mut total_chunks = 0usize;
    let mut documents = Vec::new();
    let mut errors = Vec::new();
    let mut fetched_pages = 0usize;

    while let Some(url) = queue.pop_front() {
        if fetched_pages >= max_pages || cancel.is_cancelled() {
            break;
        }
        fetched_pages += 1;

        match fetch_and_extract_web_page(&url, max_chars, cancel.clone()).await {
            Ok(page) => {
                if page.text.trim().is_empty() {
                    failed += 1;
                    errors.push(format!("{url}: extracted empty text"));
                    continue;
                }
                if opts.follow_links {
                    for link in &page.links {
                        if visited.len() >= max_pages * 3 {
                            break;
                        }
                        if let Some((_, host)) = url_origin(link) {
                            if allowed_hosts.contains(&host) && visited.insert(link.clone()) {
                                queue.push_back(link.clone());
                            }
                        }
                    }
                }
                match ctx.store.rag_upsert_document(RagDocInput {
                    collection: collection.clone(),
                    source_type: "web".into(),
                    source_uri: page.url.clone(),
                    title: page.title.clone(),
                    content: page.text,
                    tags: opts.tags.clone(),
                    chunk_size: opts.chunk_size,
                    chunk_overlap: None,
                }) {
                    Ok(out) => {
                        match out.status.as_str() {
                            "created" => created += 1,
                            "updated" => updated += 1,
                            _ => unchanged += 1,
                        }
                        total_chunks += out.chunk_count;
                        documents.push(json!({
                            "doc_id": out.doc_id,
                            "title": out.title,
                            "url": out.source_uri,
                            "status": out.status,
                            "chunks": out.chunk_count,
                        }));
                    }
                    Err(e) => {
                        failed += 1;
                        errors.push(format!("{url}: store error: {e}"));
                    }
                }
            }
            Err(e) => {
                failed += 1;
                errors.push(format!("{url}: {e}"));
            }
        }
    }

    Ok(WebIngestReport {
        collection,
        created,
        updated,
        unchanged,
        failed,
        total_chunks,
        documents,
        errors,
    })
}

// ---------- Tool Implementations ----------

pub struct WebSearchTool;
#[async_trait]
impl AgentTool for WebSearchTool {
    fn name(&self) -> &str {
        "web_search"
    }
    fn description(&self) -> &str {
        "Search the web across configured/public providers (SearXNG/Brave/Tavily if set, plus GitHub, arXiv, OpenAlex, Wikipedia JA/EN, Wikimedia Commons images, and bot-aware DDG fallback) with circuit-breaker failover. Fails explicitly if all providers fail."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Research
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::None
    }
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Search query (Japanese or English)" },
                "max_results": { "type": "integer", "description": "Maximum results (default: 8, max: 20)" },
                "region": { "type": "string", "description": "Optional search region (e.g. 'jp-jp', 'wt-wt')" },
                "kind": { "type": "string", "enum": ["auto", "general", "tech", "code", "academic", "image", "modeling_3d"], "description": "Optional search kind for provider routing" },
                "providers": { "type": "array", "items": { "type": "string" }, "description": "Optional explicit provider filter (e.g. ['github','arxiv','wikipedia'])" },
                "merge_providers": { "type": "boolean", "description": "Aggregate & deduplicate across multiple providers instead of stopping at first success" }
            },
            "required": ["query"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        self.execute_cancellable(args, ctx, CancellationToken::new())
            .await
    }
    async fn execute_cancellable(
        &self,
        args: Value,
        _ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'query'"))?;
        let max_results = args
            .get("max_results")
            .and_then(|v| v.as_u64())
            .unwrap_or(8) as usize;
        let region = args.get("region").and_then(|v| v.as_str());
        let kind_raw = args.get("kind").and_then(|v| v.as_str());
        let providers = args.get("providers").and_then(|v| v.as_array()).map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        });
        let merge_providers = args
            .get("merge_providers")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let mut req = crate::web_search::SearchRequest::new(query, max_results);
        req.kind = crate::web_search::SearchKind::parse(kind_raw, query);
        req.region = region.map(str::to_string);
        req.provider_filter = providers;
        req.merge_providers = merge_providers;

        let resp = crate::web_search::global_search_router()
            .search(req, cancel)
            .await;
        let payload = serde_json::to_string_pretty(&resp)?;
        if !resp.ok {
            return Ok(ToolOutput::err(payload));
        }
        Ok(ToolOutput::ok(payload))
    }
}

pub struct WebImageSearchTool;
#[async_trait]
impl AgentTool for WebImageSearchTool {
    fn name(&self) -> &str {
        "web_image_search"
    }
    fn description(&self) -> &str {
        "Search reference images (Wikimedia Commons + configured image search APIs) for visual/3D Blender modeling research. Optionally downloads up to 4 validated raster images to artifacts/research_refs/."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Research
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::None
    }
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Image search query (English recommended for Wikimedia Commons)" },
                "max_results": { "type": "integer", "description": "Default 6, max 10" },
                "download": { "type": "boolean", "description": "Download up to 4 validated raster reference images into artifacts/research_refs/ (default: true)" }
            },
            "required": ["query"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        self.execute_cancellable(args, ctx, CancellationToken::new())
            .await
    }
    async fn execute_cancellable(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'query'"))?;
        let max_results = args
            .get("max_results")
            .and_then(|v| v.as_u64())
            .unwrap_or(6)
            .clamp(1, 10) as usize;
        let download = args
            .get("download")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let mut req = crate::web_search::SearchRequest::new(query, max_results);
        req.kind = crate::web_search::SearchKind::Image;
        req.merge_providers = true;
        let resp = crate::web_search::global_search_router()
            .search(req, cancel.clone())
            .await;
        if !resp.ok {
            return Ok(ToolOutput::err(serde_json::to_string_pretty(&json!({
                "ok": false,
                "reference_status": "no_images_found_guessing_required",
                "search": resp,
            }))?));
        }
        let (saved_paths, dl_errors) = if download {
            crate::web_search::download_reference_images(
                &ctx.artifacts_dir,
                &resp.results,
                4,
                cancel,
            )
            .await
        } else {
            (Vec::new(), Vec::new())
        };
        let saved_strs: Vec<String> = saved_paths
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();
        let mut out = ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "ok": true,
            "reference_status": if saved_strs.is_empty() && download { "urls_only_download_failed" } else { "fetched_images" },
            "saved_reference_images": saved_strs,
            "download_errors": dl_errors,
            "search": resp,
        }))?);
        out.artifact_path = saved_paths.first().map(|p| p.to_string_lossy().to_string());
        Ok(out)
    }
}

pub struct SearchStatusTool;
#[async_trait]
impl AgentTool for SearchStatusTool {
    fn name(&self) -> &str {
        "search_status"
    }
    fn description(&self) -> &str {
        "Inspect live web search provider health, circuit-breaker states, latencies, and masked configuration status."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Research
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::None
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }
    async fn execute(&self, _args: Value, _ctx: &ToolContext) -> Result<ToolOutput> {
        let snap = crate::web_search::global_search_router().status_snapshot();
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&snap)?))
    }
}

pub struct RagIngestLocalTool;
#[async_trait]
impl AgentTool for RagIngestLocalTool {
    fn name(&self) -> &str {
        "rag_ingest_local"
    }
    fn description(&self) -> &str {
        "Index a local file or directory recursively into the persistent SQLite RAG knowledge base with automatic chunking, deduplication, and Japanese/English hybrid search vectors."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Research
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::MemoryWrite
    }
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Workspace-relative or local file/directory path (e.g. 'docs', '.', 'README.md')" },
                "collection": { "type": "string", "description": "RAG collection/topic name (default: 'default')" },
                "extensions": { "type": "array", "items": { "type": "string" }, "description": "Optional file extensions filter (e.g. ['md','rs','py'])" },
                "max_files": { "type": "integer", "description": "Max files to index (default: 80, max: 500)" },
                "tags": { "type": "array", "items": { "type": "string" } },
                "relevance_query": { "type": "string", "description": "Optional topic query to prioritize only matching files in large directories" }
            },
            "required": ["path"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        self.execute_cancellable(args, ctx, CancellationToken::new())
            .await
    }
    async fn execute_cancellable(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let path = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'path'"))?;
        let mut opts = LocalIngestOptions::default();
        if let Some(c) = args.get("collection").and_then(|v| v.as_str()) {
            opts.collection = c.to_string();
        }
        if let Some(arr) = args.get("extensions").and_then(|v| v.as_array()) {
            let exts: Vec<String> = arr
                .iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect();
            if !exts.is_empty() {
                opts.extensions = exts;
            }
        }
        if let Some(m) = args.get("max_files").and_then(|v| v.as_u64()) {
            opts.max_files = m as usize;
        }
        if let Some(arr) = args.get("tags").and_then(|v| v.as_array()) {
            opts.tags = arr
                .iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect();
        }
        opts.relevance_query = args
            .get("relevance_query")
            .and_then(|v| v.as_str())
            .map(str::to_string);

        let report = ingest_local_path(ctx, path, opts, &cancel)?;
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&report)?))
    }
}

pub struct RagIngestWebTool;
#[async_trait]
impl AgentTool for RagIngestWebTool {
    fn name(&self) -> &str {
        "rag_ingest_web"
    }
    fn description(&self) -> &str {
        "Fetch one or more web URLs (optionally crawling same-host links), extract structured text/headings, and accumulate them into the SQLite RAG knowledge base."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Research
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::MemoryWrite
    }
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "Single URL to fetch & index" },
                "urls": { "type": "array", "items": { "type": "string" }, "description": "Multiple URLs to fetch & index" },
                "collection": { "type": "string", "description": "RAG collection/topic name (default: 'default')" },
                "follow_links": { "type": "boolean", "description": "Follow linked pages on the same host up to max_pages (default: false)" },
                "max_pages": { "type": "integer", "description": "Max pages to ingest (default: 5, max: 15)" },
                "tags": { "type": "array", "items": { "type": "string" } }
            }
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        self.execute_cancellable(args, ctx, CancellationToken::new())
            .await
    }
    async fn execute_cancellable(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let mut urls = Vec::new();
        if let Some(u) = args
            .get("url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            urls.push(u.trim().to_string());
        }
        if let Some(arr) = args.get("urls").and_then(|v| v.as_array()) {
            for v in arr {
                if let Some(s) = v.as_str().filter(|s| !s.trim().is_empty()) {
                    urls.push(s.trim().to_string());
                }
            }
        }
        if urls.is_empty() {
            return Ok(ToolOutput::err(
                "Provide `url` or `urls` to ingest web pages into RAG.",
            ));
        }

        let mut opts = WebIngestOptions::default();
        if let Some(c) = args.get("collection").and_then(|v| v.as_str()) {
            opts.collection = c.to_string();
        }
        if let Some(f) = args.get("follow_links").and_then(|v| v.as_bool()) {
            opts.follow_links = f;
        }
        if let Some(m) = args.get("max_pages").and_then(|v| v.as_u64()) {
            opts.max_pages = m as usize;
        }
        if let Some(arr) = args.get("tags").and_then(|v| v.as_array()) {
            opts.tags = arr
                .iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect();
        }

        let report = ingest_web_urls(ctx, &urls, opts, cancel).await?;
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&report)?))
    }
}

pub struct RagResearchTool;
#[async_trait]
impl AgentTool for RagResearchTool {
    fn name(&self) -> &str {
        "rag_research"
    }
    fn description(&self) -> &str {
        "Research a topic across the internet and/or local files automatically, accumulate findings into the persistent SQLite RAG store, and immediately return the highest-ranked cited passages."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Research
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::MemoryWrite
    }
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "topic": { "type": "string", "description": "Research topic or question to investigate across web and/or local files" },
                "collection": { "type": "string", "description": "Target RAG collection name (default: 'default')" },
                "sources": {
                    "type": "string",
                    "enum": ["both", "web", "local"],
                    "description": "Where to gather sources from (default: 'both')"
                },
                "local_paths": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Local directories/files to scan when sources includes 'local' (default: ['.'])"
                },
                "max_web_pages": { "type": "integer", "description": "Max web pages to fetch & ingest (default: 4, max: 10)" },
                "max_local_files": { "type": "integer", "description": "Max relevant local files to ingest (default: 25, max: 100)" },
                "deep": { "type": "boolean", "description": "Enable bounded multi-query/multi-provider deep research with gap & conflict checks (default: false)" },
                "kind": { "type": "string", "enum": ["auto", "general", "tech", "code", "academic", "image", "modeling_3d"] },
                "include_images": { "type": "boolean", "description": "Fetch reference images for visual/3D modeling research (auto-enabled when kind=modeling_3d)" },
                "tags": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["topic"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        self.execute_cancellable(args, ctx, CancellationToken::new())
            .await
    }
    async fn execute_cancellable(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let topic = args
            .get("topic")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'topic'"))?;
        let collection = normalize_collection(args.get("collection").and_then(|v| v.as_str()));
        let sources = args
            .get("sources")
            .and_then(|v| v.as_str())
            .unwrap_or("both")
            .to_ascii_lowercase();
        let max_web = args
            .get("max_web_pages")
            .and_then(|v| v.as_u64())
            .unwrap_or(4)
            .clamp(1, 10) as usize;
        let max_local = args
            .get("max_local_files")
            .and_then(|v| v.as_u64())
            .unwrap_or(25)
            .clamp(1, 100) as usize;
        let tags: Vec<String> = args
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();

        let mut local_reports = Vec::new();
        if sources == "both" || sources == "local" {
            let paths: Vec<String> = args
                .get("local_paths")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .filter(|v: &Vec<String>| !v.is_empty())
                .unwrap_or_else(|| vec![".".to_string()]);
            for p in paths {
                let opts = LocalIngestOptions {
                    collection: collection.clone(),
                    max_files: max_local,
                    tags: tags.clone(),
                    relevance_query: Some(topic.to_string()),
                    ..LocalIngestOptions::default()
                };
                match ingest_local_path(ctx, &p, opts, &cancel) {
                    Ok(rep) => local_reports.push(serde_json::to_value(rep)?),
                    Err(e) => local_reports.push(json!({ "path": p, "error": e.to_string() })),
                }
            }
        }

        let deep = args.get("deep").and_then(|v| v.as_bool()).unwrap_or(false);
        let kind =
            crate::web_search::SearchKind::parse(args.get("kind").and_then(|v| v.as_str()), topic);
        let include_images = args
            .get("include_images")
            .and_then(|v| v.as_bool())
            .unwrap_or(kind == crate::web_search::SearchKind::Modeling3d);
        let mut web_report = Value::Null;
        let mut search_provider = String::new();
        let mut search_attempts = Vec::new();
        let mut queries_executed = Vec::new();
        let mut reference_images: Vec<String> = Vec::new();
        let mut reference_status = "not_requested".to_string();
        let mut conflicts = Vec::new();
        let mut gaps = Vec::new();

        let mut seen_canon_urls = HashSet::new();
        let mut used_provs_all = Vec::new();
        let mut total_urls_gathered = 0usize;

        if sources == "both" || sources == "web" {
            let sub_queries = if deep {
                crate::web_search::decompose_research_queries(topic, kind, 3)
            } else {
                vec![topic.to_string()]
            };
            let mut gathered_urls = Vec::new();

            for sq in sub_queries {
                if cancel.is_cancelled() {
                    break;
                }
                queries_executed.push(sq.clone());
                let mut sreq = crate::web_search::SearchRequest::new(&sq, max_web + 2);
                sreq.kind = kind;
                sreq.merge_providers = deep;
                let sres = crate::web_search::global_search_router()
                    .search(sreq, cancel.clone())
                    .await;
                search_attempts.extend(sres.attempts);
                for p in sres.providers_used {
                    if !used_provs_all.contains(&p) {
                        used_provs_all.push(p);
                    }
                }
                for h in sres.results {
                    if seen_canon_urls.insert(h.canonical_url) && gathered_urls.len() < max_web {
                        gathered_urls.push(h.url);
                    }
                }
                if !deep && !gathered_urls.is_empty() {
                    break;
                }
            }
            total_urls_gathered += gathered_urls.len();
            search_provider = if used_provs_all.is_empty() {
                "none".into()
            } else {
                used_provs_all.join("+")
            };

            if !gathered_urls.is_empty() {
                let mut web_tags = tags.clone();
                web_tags.push(format!("fetched:{}", chrono::Utc::now().format("%Y-%m-%d")));
                web_tags.push(format!("provider:{search_provider}"));
                web_tags.push("trust:untrusted_external".into());
                let wopts = WebIngestOptions {
                    collection: collection.clone(),
                    tags: web_tags,
                    follow_links: false,
                    max_pages: max_web,
                    ..WebIngestOptions::default()
                };
                match ingest_web_urls(ctx, &gathered_urls, wopts, cancel.clone()).await {
                    Ok(rep) => web_report = serde_json::to_value(rep)?,
                    Err(e) => web_report = json!({ "error": e.to_string() }),
                }
            } else {
                web_report = json!({
                    "ok": false,
                    "error": "All search providers failed or returned 0 URLs",
                });
            }

            if include_images && !cancel.is_cancelled() {
                let mut ireq = crate::web_search::SearchRequest::new(topic, 4);
                ireq.kind = crate::web_search::SearchKind::Image;
                let ires = crate::web_search::global_search_router()
                    .search(ireq, cancel.clone())
                    .await;
                if ires.ok {
                    let (saved, _) = crate::web_search::download_reference_images(
                        &ctx.artifacts_dir,
                        &ires.results,
                        4,
                        cancel.clone(),
                    )
                    .await;
                    reference_images = saved
                        .iter()
                        .map(|p| p.to_string_lossy().to_string())
                        .collect();
                    reference_status = if reference_images.is_empty() {
                        "urls_only_download_failed".into()
                    } else {
                        "fetched_images".into()
                    };
                } else {
                    reference_status = "no_images_found_guessing_required".into();
                }
            }
        }

        let mut top_hits = ctx
            .store
            .rag_search(topic, Some(&collection), None, 8)
            .unwrap_or_default();
        let initial_inputs: Vec<(&str, &str)> = top_hits
            .iter()
            .map(|h| (h.source_uri.as_str(), h.content.as_str()))
            .collect();
        let (init_conflicts, init_gaps) =
            crate::web_search::detect_gaps_and_conflicts(topic, &initial_inputs);

        // Bounded follow-up round (max 1) when deep research detects information gaps
        let mut followup_report = Value::Null;
        if deep
            && (sources == "both" || sources == "web")
            && !init_gaps.is_empty()
            && total_urls_gathered < max_web
            && !cancel.is_cancelled()
        {
            let followup_q = match kind {
                crate::web_search::SearchKind::Academic => format!("{topic} survey review"),
                crate::web_search::SearchKind::Modeling3d => {
                    format!("{topic} morphology reference")
                }
                crate::web_search::SearchKind::Code | crate::web_search::SearchKind::Tech => {
                    format!("{topic} architecture guide")
                }
                _ => format!("{topic} overview"),
            };
            queries_executed.push(followup_q.clone());
            let remaining = max_web.saturating_sub(total_urls_gathered);
            let mut freq = crate::web_search::SearchRequest::new(&followup_q, remaining + 2);
            freq.kind = kind;
            freq.merge_providers = true;
            let fres = crate::web_search::global_search_router()
                .search(freq, cancel.clone())
                .await;
            search_attempts.extend(fres.attempts);
            for p in fres.providers_used {
                if !used_provs_all.contains(&p) {
                    used_provs_all.push(p);
                }
            }
            if !used_provs_all.is_empty() {
                search_provider = used_provs_all.join("+");
            }
            let mut followup_urls = Vec::new();
            for h in fres.results {
                if seen_canon_urls.insert(h.canonical_url) && followup_urls.len() < remaining {
                    followup_urls.push(h.url);
                }
            }
            if !followup_urls.is_empty() {
                let mut web_tags = tags.clone();
                web_tags.push(format!("fetched:{}", chrono::Utc::now().format("%Y-%m-%d")));
                web_tags.push(format!("provider:{search_provider}"));
                web_tags.push("trust:untrusted_external".into());
                web_tags.push("research_round:2".into());
                let wopts = WebIngestOptions {
                    collection: collection.clone(),
                    tags: web_tags,
                    follow_links: false,
                    max_pages: remaining,
                    ..WebIngestOptions::default()
                };
                match ingest_web_urls(ctx, &followup_urls, wopts, cancel.clone()).await {
                    Ok(rep) => followup_report = serde_json::to_value(rep)?,
                    Err(e) => followup_report = json!({ "error": e.to_string() }),
                }
                top_hits = ctx
                    .store
                    .rag_search(topic, Some(&collection), None, 8)
                    .unwrap_or_default();
                let recheck_inputs: Vec<(&str, &str)> = top_hits
                    .iter()
                    .map(|h| (h.source_uri.as_str(), h.content.as_str()))
                    .collect();
                let (c2, g2) = crate::web_search::detect_gaps_and_conflicts(topic, &recheck_inputs);
                conflicts.extend(c2);
                gaps.extend(g2);
            } else {
                conflicts.extend(init_conflicts);
                gaps.extend(init_gaps);
            }
        } else {
            conflicts.extend(init_conflicts);
            gaps.extend(init_gaps);
        }
        let hit_summaries: Vec<Value> = top_hits
            .into_iter()
            .map(|h| {
                json!({
                    "doc_id": h.doc_id,
                    "score": (h.score * 1000.0).round() / 1000.0,
                    "source_type": h.source_type,
                    "source_uri": h.source_uri,
                    "title": h.title,
                    "section": h.section,
                    "trust": if h.source_type == "web" { "untrusted_external_data" } else { "local" },
                    "content": h.content.chars().take(1200).collect::<String>(),
                })
            })
            .collect();

        let web_only_failed = sources == "web" && search_provider == "none";
        let mut out = if web_only_failed {
            ToolOutput::err(serde_json::to_string_pretty(&json!({
                "ok": false,
                "topic": topic,
                "collection": collection,
                "sources": sources,
                "deep": deep,
                "kind": kind.as_str(),
                "queries_executed": queries_executed,
                "web_search_provider": search_provider,
                "search_attempts": search_attempts,
                "web_ingest": web_report,
                "reference_status": reference_status,
                "reference_images": reference_images,
                "conflicts": conflicts,
                "gaps": gaps,
            }))?)
        } else {
            ToolOutput::ok(serde_json::to_string_pretty(&json!({
                "ok": true,
                "topic": topic,
                "collection": collection,
                "sources": sources,
                "deep": deep,
                "kind": kind.as_str(),
                "queries_executed": queries_executed,
                "web_search_provider": search_provider,
                "search_attempts": search_attempts,
                "local_ingest": local_reports,
                "web_ingest": web_report,
                "followup_ingest": followup_report,
                "reference_status": reference_status,
                "reference_images": reference_images,
                "conflicts": conflicts,
                "gaps": gaps,
                "retrieved_count": hit_summaries.len(),
                "top_passages": hit_summaries,
            }))?)
        };
        out.artifact_path = reference_images.first().cloned();
        Ok(out)
    }
}

pub struct RagSearchTool;
#[async_trait]
impl AgentTool for RagSearchTool {
    fn name(&self) -> &str {
        "rag_search"
    }
    fn description(&self) -> &str {
        "Search the accumulated SQLite RAG knowledge base using Japanese/English hybrid BM25 + vector cosine retrieval and return cited passages."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Research
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::None
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Natural-language query or keywords (Japanese or English)" },
                "collection": { "type": "string", "description": "Optional collection name filter; omit to search all collections" },
                "source_type": { "type": "string", "enum": ["web", "local_file", "note"], "description": "Optional source type filter" },
                "top_k": { "type": "integer", "description": "Max chunks to return (default: 6, max: 20)" }
            },
            "required": ["query"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'query'"))?;
        let collection = args.get("collection").and_then(|v| v.as_str());
        let source_type = args.get("source_type").and_then(|v| v.as_str());
        let top_k = args
            .get("top_k")
            .and_then(|v| v.as_u64())
            .unwrap_or(6)
            .clamp(1, 20) as usize;

        let hits = ctx
            .store
            .rag_search(query, collection, source_type, top_k)?;
        if hits.is_empty() {
            let stats = ctx.store.rag_stats().ok();
            let doc_cnt = stats.map(|s| s.document_count).unwrap_or(0);
            return Ok(ToolOutput::ok(format!(
                "No RAG passages matched '{query}' (total indexed documents: {doc_cnt}). Use `rag_research`, `rag_ingest_local`, or `rag_ingest_web` to accumulate sources."
            )));
        }
        let mut out = format!("Found {} RAG passage(s) for '{query}':\n\n", hits.len());
        for (i, h) in hits.iter().enumerate() {
            out.push_str(&format!(
                "[{}] (doc#{} | col={} | {} | score={:.3})\nTitle: {}\nSource: {}\nSection: {}\n{}\n\n",
                i + 1,
                h.doc_id,
                h.collection,
                h.source_type,
                h.score,
                h.title,
                h.source_uri,
                h.section,
                h.content
            ));
        }
        Ok(ToolOutput::ok(out))
    }
}

pub struct RagManageTool;
#[async_trait]
impl AgentTool for RagManageTool {
    fn name(&self) -> &str {
        "rag_manage"
    }
    fn description(&self) -> &str {
        "Inspect or manage the SQLite RAG knowledge base: view stats/collections/documents, add a synthesized note, read full document chunks, or delete a document/collection."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Research
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::MemoryWrite
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["stats", "list", "get", "add_note", "delete_doc", "delete_collection"],
                    "description": "Management action (default: 'stats')"
                },
                "collection": { "type": "string" },
                "doc_id": { "type": "integer" },
                "title": { "type": "string", "description": "Note title (for add_note)" },
                "content": { "type": "string", "description": "Note markdown content (for add_note)" },
                "tags": { "type": "array", "items": { "type": "string" } },
                "limit": { "type": "integer" }
            }
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let action = args
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("stats")
            .to_ascii_lowercase();
        let collection = args.get("collection").and_then(|v| v.as_str());
        match action.as_str() {
            "stats" => {
                let stats = ctx.store.rag_stats()?;
                Ok(ToolOutput::ok(serde_json::to_string_pretty(&stats)?))
            }
            "list" => {
                let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize;
                let docs = ctx.store.rag_list_documents(collection, limit)?;
                Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
                    "count": docs.len(),
                    "documents": docs,
                }))?))
            }
            "get" => {
                let doc_id = args
                    .get("doc_id")
                    .and_then(|v| v.as_i64())
                    .ok_or_else(|| anyhow!("missing 'doc_id'"))?;
                match ctx.store.rag_get_document(doc_id)? {
                    Some((doc, chunks)) => {
                        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
                            "document": doc,
                            "chunks": chunks,
                        }))?))
                    }
                    None => Ok(ToolOutput::err(format!(
                        "RAG document #{doc_id} not found."
                    ))),
                }
            }
            "add_note" => {
                let title = args
                    .get("title")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("missing 'title'"))?;
                let content = args
                    .get("content")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("missing 'content'"))?;
                let col = normalize_collection(collection);
                let tags: Vec<String> = args
                    .get("tags")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let slug = normalize_collection(Some(title));
                let out = ctx.store.rag_upsert_document(RagDocInput {
                    collection: col,
                    source_type: "note".into(),
                    source_uri: format!("note://{slug}"),
                    title: title.to_string(),
                    content: content.to_string(),
                    tags,
                    chunk_size: None,
                    chunk_overlap: None,
                })?;
                Ok(ToolOutput::ok(serde_json::to_string_pretty(&out)?))
            }
            "delete_doc" => {
                let doc_id = args
                    .get("doc_id")
                    .and_then(|v| v.as_i64())
                    .ok_or_else(|| anyhow!("missing 'doc_id'"))?;
                let ok = ctx.store.rag_delete_document(doc_id)?;
                Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
                    "deleted": ok,
                    "doc_id": doc_id,
                }))?))
            }
            "delete_collection" => {
                let col = collection.ok_or_else(|| anyhow!("missing 'collection'"))?;
                let removed = ctx.store.rag_delete_collection(col)?;
                Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
                    "deleted_documents": removed,
                    "collection": normalize_collection(Some(col)),
                }))?))
            }
            other => Ok(ToolOutput::err(format!(
                "Unknown rag_manage action '{other}'"
            ))),
        }
    }
}
