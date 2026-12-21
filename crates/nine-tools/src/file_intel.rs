//! File attachment storage, structural parsing/analysis, and Hybrid RAG learning tools.
//!
//! Supported formats:
//! - Text, source code, Markdown, JSON, CSV/TSV, HTML (reusing `rag_tools::extract_structured_html`)
//! - Office OOXML (`.docx`, `.xlsx`, `.pptx`) via minimal pure-Rust ZIP reader + `flate2` Deflate
//! - PDF (`.pdf`) via pure-Rust stream extractor (uncompressed + `FlateDecode`, explicit quality status)
//! - Images (`.png`, `.jpg`, `.jpeg`, `.webp`, `.gif`, `.bmp`) header dimension inspection + Vision data URL
//! - 3D / model headers (`.stl`, `.glb`, `.obj`, `.ply`, `.gguf`, `.blend`)

use crate::{rag_tools, AgentTool, ToolContext};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use base64::Engine as _;
use chrono::Utc;
use flate2::read::DeflateDecoder;
use nine_memory::rag::{normalize_collection, RagDocInput};
use nine_memory::MemoryCreate;
use nine_protocol::{SideEffectClass, ToolCategory, ToolOutput, ToolRisk};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const MAX_UPLOAD_BYTES: usize = 25 * 1024 * 1024;
pub const MAX_INLINE_IMAGE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_EXTRACT_CHARS: usize = 250_000;
const MAX_ZIP_ENTRIES: usize = 200;
const MAX_ZIP_EXTRACTED_BYTES: usize = 16 * 1024 * 1024;

/// Unified intermediate representation for Knowledge Base registration (HR-03).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnowledgeArtifact {
    pub source: String,
    pub source_hash: String,
    pub analyzer: String,
    pub analyzer_version: String,
    /// `"unsupported" | "header_only" | "metadata_only" | "structural" | "semantic" | "partial" | "failed"`
    pub support_level: String,
    pub extraction_status: String,
    pub structured_data: Value,
    pub semantic_description: String,
    pub searchable_chunks: Vec<(String, String)>,
    pub previews: Vec<String>,
    pub relations: Vec<String>,
    pub provenance: String,
    pub validation: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileAnalysisReport {
    pub filename: String,
    pub ext: String,
    pub mime_type: String,
    pub size_bytes: usize,
    pub content_hash: String,
    /// `"code"` | `"document"` | `"table"` | `"structured"` | `"pdf"` | `"image"` | `"model3d"` | `"binary"`
    pub kind: String,
    /// `"ok"` | `"partial"` | `"scanned_or_encoded"` | `"vision_ready"` | `"metadata_only"` | `"empty"` | `"error"`
    pub extraction_status: String,
    pub extraction_note: String,
    pub truncated: bool,
    pub stats: Value,
    pub outline: Vec<String>,
    pub summary: String,
    pub preview: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text_extracted: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_data_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadedFileEntry {
    pub stored_name: String,
    pub filename: String,
    pub size_bytes: u64,
    pub modified_at: String,
}

pub fn sanitize_filename(raw: &str) -> String {
    let normalized = raw.replace('\\', "/");
    let base = normalized
        .rsplit('/')
        .next()
        .unwrap_or("attachment.bin")
        .trim();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    let result = if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "attachment.bin".to_string()
    } else {
        trimmed.to_string()
    };
    if result.chars().count() > 120 {
        let p = Path::new(&result);
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{}", e.chars().take(12).collect::<String>()))
            .unwrap_or_default();
        let stem: String = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("file")
            .chars()
            .take(80)
            .collect();
        format!("{stem}{ext}")
    } else {
        result
    }
}

pub fn uploads_dir(workspace: &Path) -> PathBuf {
    workspace.join(".nine-agent").join("uploads")
}

pub fn save_upload_bytes(workspace: &Path, filename: &str, data: &[u8]) -> Result<String> {
    if data.len() > MAX_UPLOAD_BYTES {
        return Err(anyhow!(
            "File exceeds {MAX_UPLOAD_BYTES} bytes limit ({} bytes)",
            data.len()
        ));
    }
    let dir = uploads_dir(workspace);
    std::fs::create_dir_all(&dir)?;
    let safe = sanitize_filename(filename);
    let stamp = Utc::now().format("%Y%m%d_%H%M%S_%3f");
    let stored = format!("{stamp}_{safe}");
    let target = dir.join(&stored);
    // Strict containment check
    let dir_canon = std::fs::canonicalize(&dir)?;
    std::fs::write(&target, data)?;
    let tgt_canon = std::fs::canonicalize(&target)?;
    if !tgt_canon.starts_with(&dir_canon) {
        let _ = std::fs::remove_file(&target);
        return Err(anyhow!("Invalid upload path rejected"));
    }
    Ok(stored)
}

pub fn read_upload_bytes(workspace: &Path, stored_name: &str) -> Result<(String, Vec<u8>)> {
    let safe_stored = sanitize_filename(stored_name);
    let dir = uploads_dir(workspace);
    let path = dir.join(&safe_stored);
    let dir_canon = std::fs::canonicalize(&dir)?;
    let path_canon = std::fs::canonicalize(&path)
        .map_err(|_| anyhow!("Uploaded file not found: {safe_stored}"))?;
    if !path_canon.starts_with(&dir_canon) {
        return Err(anyhow!("Upload path traversal rejected"));
    }
    let bytes = std::fs::read(&path_canon)?;
    let display = safe_stored
        .splitn(4, '_')
        .nth(3)
        .filter(|s| !s.is_empty())
        .unwrap_or(&safe_stored)
        .to_string();
    Ok((display, bytes))
}

pub fn list_uploads(workspace: &Path) -> Vec<UploadedFileEntry> {
    let dir = uploads_dir(workspace);
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for ent in rd.flatten() {
        let Ok(meta) = ent.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let stored_name = ent.file_name().to_string_lossy().to_string();
        let filename = stored_name
            .splitn(4, '_')
            .nth(3)
            .filter(|s| !s.is_empty())
            .unwrap_or(&stored_name)
            .to_string();
        let modified_at = meta
            .modified()
            .ok()
            .map(|t| chrono::DateTime::<Utc>::from(t).to_rfc3339())
            .unwrap_or_default();
        items.push(UploadedFileEntry {
            stored_name,
            filename,
            size_bytes: meta.len(),
            modified_at,
        });
    }
    items.sort_by(|a, b| b.stored_name.cmp(&a.stored_name));
    items
}

pub fn delete_upload(workspace: &Path, stored_name: &str) -> Result<bool> {
    let safe = sanitize_filename(stored_name);
    let dir = uploads_dir(workspace);
    if !dir.exists() {
        return Ok(false);
    }
    let target = dir.join(&safe);
    if !target.exists() {
        return Ok(false);
    }
    let dir_canon = std::fs::canonicalize(&dir)?;
    let tgt_canon = std::fs::canonicalize(&target)?;
    if !tgt_canon.starts_with(&dir_canon) {
        return Err(anyhow!("Upload path traversal rejected"));
    }
    std::fs::remove_file(&tgt_canon)?;
    Ok(true)
}

fn guess_mime(ext: &str) -> &'static str {
    match ext {
        ".png" => "image/png",
        ".jpg" | ".jpeg" => "image/jpeg",
        ".webp" => "image/webp",
        ".gif" => "image/gif",
        ".bmp" => "image/bmp",
        ".pdf" => "application/pdf",
        ".docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ".xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ".pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        ".json" | ".jsonl" => "application/json",
        ".csv" => "text/csv",
        ".tsv" => "text/tab-separated-values",
        ".md" | ".markdown" => "text/markdown",
        ".html" | ".htm" => "text/html",
        ".xml" | ".svg" => "application/xml",
        ".txt" | ".log" | ".rs" | ".py" | ".js" | ".ts" | ".c" | ".cpp" | ".h" | ".cu" | ".ps1"
        | ".scad" | ".toml" | ".yaml" | ".yml" => "text/plain",
        ".glb" => "model/gltf-binary",
        ".stl" => "model/stl",
        _ => "application/octet-stream",
    }
}

fn fnv1a_hex(data: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn estimate_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let mut cjk = 0usize;
    let mut other = 0usize;
    for ch in text.chars() {
        if ('\u{3000}'..='\u{9fff}').contains(&ch)
            || ('\u{f900}'..='\u{faff}').contains(&ch)
            || ('\u{ff00}'..='\u{ffef}').contains(&ch)
        {
            cjk += 1;
        } else {
            other += 1;
        }
    }
    ((cjk as f64 * 1.05) + (other as f64 * 0.28))
        .ceil()
        .max(1.0) as usize
}

fn lang_for_ext(ext: &str) -> &'static str {
    match ext {
        ".py" | ".pyw" => "python",
        ".rs" => "rust",
        ".js" | ".mjs" | ".cjs" => "javascript",
        ".ts" | ".mts" => "typescript",
        ".tsx" => "tsx",
        ".jsx" => "jsx",
        ".c" | ".h" => "c",
        ".cc" | ".cpp" | ".cxx" | ".hpp" => "cpp",
        ".cu" | ".cuh" => "cuda",
        ".cs" => "csharp",
        ".java" => "java",
        ".go" => "go",
        ".ps1" | ".psm1" => "powershell",
        ".sh" | ".bash" => "bash",
        ".bat" | ".cmd" => "batch",
        ".sql" => "sql",
        ".scad" => "openscad",
        ".md" | ".markdown" => "markdown",
        ".json" => "json",
        ".jsonl" => "jsonl",
        ".yaml" | ".yml" => "yaml",
        ".toml" => "toml",
        ".csv" => "csv",
        ".tsv" => "tsv",
        ".html" | ".htm" => "html",
        ".xml" | ".svg" => "xml",
        ".css" | ".scss" => "css",
        ".diff" | ".patch" => "diff",
        _ => "text",
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> (String, bool) {
    let count = text.chars().count();
    if count <= max_chars {
        (text.to_string(), false)
    } else {
        (text.chars().take(max_chars).collect(), true)
    }
}

fn extract_outline(text: &str, lang: &str) -> Vec<String> {
    let pat = match lang {
        "markdown" => r"^(#{1,4}\s+.+)$",
        "python" => r"^\s*((?:async\s+)?def\s+\w+\s*\(|class\s+\w+)",
        "rust" => {
            r"^\s*((?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:fn|struct|enum|trait|impl)\s+[A-Za-z0-9_<>:]+)"
        }
        "javascript" | "typescript" | "jsx" | "tsx" => {
            r"^\s*((?:export\s+)?(?:async\s+)?(?:function|class|interface|type)\s+[A-Za-z0-9_]+)"
        }
        "c" | "cpp" | "cuda" | "csharp" | "java" | "go" => {
            r"^\s*((?:__global__|__device__|struct|class|enum|func|type|namespace)\s+[A-Za-z0-9_]+)"
        }
        "powershell" => r"(?i)^\s*(function\s+[A-Za-z0-9_-]+)",
        "openscad" => r"^\s*((?:module|function)\s+[A-Za-z0-9_]+)",
        _ => return Vec::new(),
    };
    let Ok(re) = Regex::new(pat) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if let Some(c) = re.captures(line) {
            if let Some(m) = c.get(1) {
                let s: String = m.as_str().trim().chars().take(96).collect();
                out.push(format!("L{}: {s}", i + 1));
                if out.len() >= 40 {
                    break;
                }
            }
        }
    }
    out
}

fn split_delimited_line(line: &str, delim: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            if in_quotes && chars.peek() == Some(&'"') {
                cur.push('"');
                chars.next();
            } else {
                in_quotes = !in_quotes;
            }
        } else if ch == delim && !in_quotes {
            out.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    out.push(cur.trim().to_string());
    out
}

fn analyze_table(text: &str, delim: char) -> Value {
    let mut rows: Vec<Vec<String>> = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        rows.push(split_delimited_line(line, delim));
        if rows.len() >= 5001 {
            break;
        }
    }
    if rows.is_empty() {
        return json!({ "rows": 0, "columns": 0, "schema": [] });
    }
    let header = &rows[0];
    let data = &rows[1..];
    let cols = rows.iter().take(20).map(Vec::len).max().unwrap_or(0);
    let mut schema = Vec::new();
    for ci in 0..cols.min(32) {
        let name = header
            .get(ci)
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("col_{}", ci + 1));
        let samples: Vec<&str> = data
            .iter()
            .take(200)
            .filter_map(|r| r.get(ci))
            .map(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .collect();
        let col_type = if samples.is_empty() {
            "empty"
        } else if samples.iter().all(|s| s.parse::<i64>().is_ok()) {
            "int"
        } else if samples.iter().all(|s| s.parse::<f64>().is_ok()) {
            "float"
        } else if samples.iter().all(|s| {
            matches!(
                s.to_ascii_lowercase().as_str(),
                "true" | "false" | "0" | "1" | "yes" | "no"
            )
        }) {
            "bool"
        } else {
            "text"
        };
        let first_sample: String = samples
            .first()
            .map(|s| s.chars().take(48).collect())
            .unwrap_or_default();
        schema.push(json!({ "name": name, "type": col_type, "sample": first_sample }));
    }
    json!({
        "rows": data.len(),
        "columns": cols,
        "schema": schema,
        "rows_capped": rows.len() >= 5001,
    })
}

fn json_depth(v: &Value, cur: usize) -> usize {
    match v {
        Value::Object(map) => map
            .values()
            .take(50)
            .map(|x| json_depth(x, cur + 1))
            .max()
            .unwrap_or(cur),
        Value::Array(arr) => arr
            .iter()
            .take(50)
            .map(|x| json_depth(x, cur + 1))
            .max()
            .unwrap_or(cur),
        _ => cur,
    }
}

// ---------- Minimal Safe Pure-Rust ZIP Reader (Stored + Deflate via flate2) ----------

fn read_u16_le(data: &[u8], off: usize) -> Option<u16> {
    let bytes = data.get(off..off + 2)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32_le(data: &[u8], off: usize) -> Option<u32> {
    let bytes = data.get(off..off + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_u64_le(data: &[u8], off: usize) -> Option<u64> {
    let bytes = data.get(off..off + 8)?;
    Some(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

fn read_f32_le(data: &[u8], off: usize) -> Option<f32> {
    Some(f32::from_bits(read_u32_le(data, off)?))
}

fn extract_zip_entries(data: &[u8]) -> Result<HashMap<String, Vec<u8>>> {
    // Locate End of Central Directory (EOCD)
    let search_start = data.len().saturating_sub(65_557);
    let mut eocd_off = None;
    for i in (search_start..=data.len().saturating_sub(22)).rev() {
        if data.get(i..i + 4) == Some(&[0x50, 0x4b, 0x05, 0x06]) {
            eocd_off = Some(i);
            break;
        }
    }
    let eocd = eocd_off.ok_or_else(|| anyhow!("ZIP EOCD signature not found"))?;
    let total_entries = read_u16_le(data, eocd + 10).unwrap_or(0) as usize;
    if total_entries > MAX_ZIP_ENTRIES {
        return Err(anyhow!(
            "ZIP entry limit exceeded ({total_entries} > {MAX_ZIP_ENTRIES})"
        ));
    }
    let cd_offset = read_u32_le(data, eocd + 16).unwrap_or(0) as usize;

    let mut pos = cd_offset;
    let mut budget = 0usize;
    let mut out = HashMap::new();
    for _ in 0..total_entries {
        if data.get(pos..pos + 4) != Some(&[0x50, 0x4b, 0x01, 0x02]) {
            break;
        }
        let method = read_u16_le(data, pos + 10).unwrap_or(0);
        let comp_size = read_u32_le(data, pos + 20).unwrap_or(0) as usize;
        let name_len = read_u16_le(data, pos + 28).unwrap_or(0) as usize;
        let extra_len = read_u16_le(data, pos + 30).unwrap_or(0) as usize;
        let comment_len = read_u16_le(data, pos + 32).unwrap_or(0) as usize;
        let local_off = read_u32_le(data, pos + 42).unwrap_or(0) as usize;
        let Some(name_bytes) = data.get(pos + 46..pos + 46 + name_len) else {
            break;
        };
        let name = String::from_utf8_lossy(name_bytes).to_string();
        pos += 46 + name_len + extra_len + comment_len;

        // Only decompress XML files we actually inspect for OOXML docs
        if !name.ends_with(".xml") {
            continue;
        }
        if data.get(local_off..local_off + 4) != Some(&[0x50, 0x4b, 0x03, 0x04]) {
            continue;
        }
        let l_name_len = read_u16_le(data, local_off + 26).unwrap_or(0) as usize;
        let l_extra_len = read_u16_le(data, local_off + 28).unwrap_or(0) as usize;
        let data_start = local_off + 30 + l_name_len + l_extra_len;
        let Some(raw) = data.get(data_start..data_start.saturating_add(comp_size)) else {
            continue;
        };

        let decoded = match method {
            0 => raw.to_vec(),
            8 => {
                let mut dec = DeflateDecoder::new(raw);
                let mut buf = Vec::new();
                let limit = (MAX_ZIP_EXTRACTED_BYTES.saturating_sub(budget) + 1) as u64;
                dec.by_ref().take(limit).read_to_end(&mut buf)?;
                buf
            }
            _ => continue,
        };
        budget += decoded.len();
        if budget > MAX_ZIP_EXTRACTED_BYTES {
            return Err(anyhow!("ZIP expanded size limit exceeded"));
        }
        out.insert(name, decoded);
    }
    Ok(out)
}

fn xml_unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

fn xml_text_runs(xml: &str, tag_suffix: &str) -> Vec<String> {
    let pat = format!(
        r"(?s)<(?:[A-Za-z0-9_]+:)?{tag_suffix}(?:\s[^>]*)?>(.*?)</(?:[A-Za-z0-9_]+:)?{tag_suffix}>"
    );
    let Ok(re) = Regex::new(&pat) else {
        return Vec::new();
    };
    re.captures_iter(xml)
        .filter_map(|c| c.get(1).map(|m| xml_unescape(m.as_str())))
        .collect()
}

fn xml_strip_tags_to_lines(xml: &str, break_tags: &[&str]) -> Vec<String> {
    static RE_TAG: OnceLock<Regex> = OnceLock::new();
    let re = RE_TAG.get_or_init(|| Regex::new(r"(?s)<[^>]+>").unwrap());
    let mut prepared = xml.to_string();
    for bt in break_tags {
        prepared = prepared
            .replace(&format!("</{bt}>"), "\n")
            .replace(&format!("</w:{bt}>"), "\n")
            .replace(&format!("</a:{bt}>"), "\n");
    }
    let stripped = xml_unescape(&re.replace_all(&prepared, ""));
    stripped
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn parse_ooxml(data: &[u8], ext: &str) -> Result<(String, Value, &'static str)> {
    let entries = extract_zip_entries(data)?;
    match ext {
        ".docx" => {
            let doc_xml = entries
                .get("word/document.xml")
                .ok_or_else(|| anyhow!("Missing word/document.xml"))?;
            let xml = String::from_utf8_lossy(doc_xml);
            let lines = xml_strip_tags_to_lines(&xml, &["p", "tr"]);
            let tables = xml.matches("<w:tbl").count();
            let status = if lines.is_empty() { "empty" } else { "ok" };
            Ok((
                lines.join("\n"),
                json!({ "paragraphs": lines.len(), "tables": tables }),
                status,
            ))
        }
        ".xlsx" => {
            let shared: Vec<String> = entries
                .get("xl/sharedStrings.xml")
                .map(|b| {
                    let s = String::from_utf8_lossy(b);
                    xml_text_runs(&s, "si")
                        .into_iter()
                        .map(|si| xml_text_runs(&si, "t").join(""))
                        .collect()
                })
                .unwrap_or_default();
            let mut sheet_names = Vec::new();
            if let Some(wb) = entries.get("xl/workbook.xml") {
                let s = String::from_utf8_lossy(wb);
                if let Ok(re) = Regex::new(r#"<sheet\b[^>]*name="([^"]+)""#) {
                    for c in re.captures_iter(&s) {
                        if let Some(m) = c.get(1) {
                            sheet_names.push(xml_unescape(m.as_str()));
                        }
                    }
                }
            }
            let mut sheet_keys: Vec<String> = entries
                .keys()
                .filter(|k| k.starts_with("xl/worksheets/sheet") && k.ends_with(".xml"))
                .cloned()
                .collect();
            sheet_keys.sort();
            let re_row = Regex::new(r"(?s)<row\b[^>]*>(.*?)</row>").unwrap();
            let re_cell = Regex::new(r#"(?s)<c\b([^>]*)>(.*?)</c>"#).unwrap();
            let re_val = Regex::new(r"(?s)<v>(.*?)</v>").unwrap();

            let mut blocks = Vec::new();
            let mut total_rows = 0usize;
            for (s_idx, sk) in sheet_keys.iter().take(20).enumerate() {
                let title = sheet_names.get(s_idx).map(String::as_str).unwrap_or(sk);
                let xml = String::from_utf8_lossy(&entries[sk]);
                let mut lines = vec![format!("## Sheet: {title}")];
                let mut r_cnt = 0usize;
                for rc in re_row.captures_iter(&xml) {
                    let mut vals = Vec::new();
                    for cc in re_cell.captures_iter(&rc[1]) {
                        let attrs = &cc[1];
                        let inner = &cc[2];
                        let is_shared = attrs.contains(r#"t="s""#);
                        if attrs.contains(r#"t="inlineStr""#) {
                            vals.push(xml_text_runs(inner, "t").join(""));
                        } else if let Some(vc) = re_val.captures(inner) {
                            let raw_v = xml_unescape(&vc[1]);
                            if is_shared {
                                if let Ok(idx) = raw_v.parse::<usize>() {
                                    vals.push(shared.get(idx).cloned().unwrap_or(raw_v));
                                } else {
                                    vals.push(raw_v);
                                }
                            } else {
                                vals.push(raw_v);
                            }
                        }
                    }
                    if vals.iter().any(|v| !v.trim().is_empty()) {
                        lines.push(vals.join(" | "));
                        r_cnt += 1;
                    }
                    if r_cnt >= 500 {
                        lines.push("... (rows capped at 500 per sheet)".to_string());
                        break;
                    }
                }
                total_rows += r_cnt;
                blocks.push(lines.join("\n"));
            }
            let text = blocks.join("\n\n");
            let status = if text.trim().is_empty() {
                "empty"
            } else {
                "ok"
            };
            Ok((
                text,
                json!({ "sheets": sheet_keys.len(), "sheet_names": sheet_names, "rows": total_rows }),
                status,
            ))
        }
        ".pptx" => {
            let mut slides: Vec<(usize, String)> = entries
                .keys()
                .filter(|k| k.starts_with("ppt/slides/slide") && k.ends_with(".xml"))
                .map(|k| {
                    let num = k
                        .trim_start_matches("ppt/slides/slide")
                        .trim_end_matches(".xml")
                        .parse::<usize>()
                        .unwrap_or(0);
                    (num, k.clone())
                })
                .collect();
            slides.sort_by_key(|(n, _)| *n);
            let mut blocks = Vec::new();
            for (n, key) in slides.iter().take(100) {
                let xml = String::from_utf8_lossy(&entries[key]);
                let runs = xml_text_runs(&xml, "t");
                if !runs.is_empty() {
                    blocks.push(format!("## Slide {n}\n{}", runs.join("\n")));
                }
            }
            let text = blocks.join("\n\n");
            let status = if text.trim().is_empty() {
                "empty"
            } else {
                "ok"
            };
            Ok((text, json!({ "slides": slides.len() }), status))
        }
        _ => Err(anyhow!("Unsupported OOXML extension: {ext}")),
    }
}

// ---------- Pure-Rust PDF Stream Text Extractor ----------

fn unescape_pdf_literal(raw: &[u8]) -> String {
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0usize;
    while i < raw.len() {
        let b = raw[i];
        if b == b'\\' && i + 1 < raw.len() {
            let n = raw[i + 1];
            match n {
                b'(' | b')' | b'\\' => {
                    out.push(n);
                    i += 2;
                }
                b'n' => {
                    out.push(b'\n');
                    i += 2;
                }
                b'r' => {
                    out.push(b'\r');
                    i += 2;
                }
                b't' => {
                    out.push(b'\t');
                    i += 2;
                }
                b'0'..=b'7' => {
                    let mut val = u32::from(n - b'0');
                    let mut j = i + 2;
                    for _ in 0..2 {
                        if let Some(&d) = raw.get(j) {
                            if (b'0'..=b'7').contains(&d) {
                                val = val * 8 + u32::from(d - b'0');
                                j += 1;
                                continue;
                            }
                        }
                        break;
                    }
                    out.push((val & 0xff) as u8);
                    i = j;
                }
                b'\r' | b'\n' => {
                    i += 2;
                    if n == b'\r' && raw.get(i) == Some(&b'\n') {
                        i += 1;
                    }
                }
                _ => {
                    out.push(n);
                    i += 2;
                }
            }
        } else {
            out.push(b);
            i += 1;
        }
    }
    if out.starts_with(&[0xfe, 0xff]) {
        let u16s: Vec<u16> = out[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| u16::from_be_bytes(*p))
            .collect();
        String::from_utf16_lossy(&u16s)
    } else {
        String::from_utf8(out)
            .unwrap_or_else(|e| e.into_bytes().iter().map(|&b| b as char).collect())
    }
}

fn find_subslice(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from + needle.len() > hay.len() {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| from + p)
}

fn extract_pdf_bt_text(content: &[u8]) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut pos = 0usize;
    while let Some(bt) = find_subslice(content, b"BT", pos) {
        let Some(et) = find_subslice(content, b"ET", bt + 2) else {
            break;
        };
        let block = &content[bt + 2..et];
        let mut i = 0usize;
        while i < block.len() {
            if block[i] == b'(' {
                let start = i + 1;
                let mut j = start;
                let mut depth = 1usize;
                while j < block.len() && depth > 0 {
                    if block[j] == b'\\' {
                        j += 2;
                        continue;
                    }
                    if block[j] == b'(' {
                        depth += 1;
                    } else if block[j] == b')' {
                        depth -= 1;
                        if depth == 0 {
                            let s = unescape_pdf_literal(&block[start..j]);
                            if !s.trim().is_empty() {
                                pieces.push(s);
                            }
                            i = j + 1;
                            break;
                        }
                    }
                    j += 1;
                }
                if depth > 0 {
                    break;
                }
            } else {
                i += 1;
            }
        }
        pieces.push("\n".to_string());
        pos = et + 2;
    }
    pieces
}

fn parse_pdf(data: &[u8]) -> (String, Value, &'static str, String) {
    let raw_lossy = String::from_utf8_lossy(data);
    let re_page = Regex::new(r"/Type\s*/Page\b").unwrap();
    let pages = re_page
        .find_iter(&raw_lossy)
        .filter(|m| !raw_lossy[m.end()..].starts_with('s'))
        .count();

    let title = Regex::new(r"/Title\s*\(((?:\\.|[^\\()])*)\)")
        .ok()
        .and_then(|re| re.captures(&raw_lossy))
        .map(|c| unescape_pdf_literal(c[1].as_bytes()))
        .unwrap_or_default();

    let mut chunks = Vec::new();
    let mut pos = 0usize;
    let mut streams = 0usize;
    let mut total_chars = 0usize;
    while let Some(st) = find_subslice(data, b"stream", pos) {
        let mut s_start = st + 6;
        if data.get(s_start) == Some(&b'\r') {
            s_start += 1;
        }
        if data.get(s_start) == Some(&b'\n') {
            s_start += 1;
        } else {
            pos = st + 6;
            continue;
        }
        let Some(en) = find_subslice(data, b"endstream", s_start) else {
            break;
        };
        streams += 1;
        if streams > 300 {
            break;
        }
        let hdr = &data[st.saturating_sub(256)..st];
        let hdr_str = String::from_utf8_lossy(hdr);
        if hdr_str.contains("/Image") && hdr_str.contains("/Subtype") {
            pos = en + 9;
            continue;
        }
        let mut stream_bytes = &data[s_start..en];
        while matches!(stream_bytes.last(), Some(b'\r' | b'\n')) {
            stream_bytes = &stream_bytes[..stream_bytes.len() - 1];
        }

        let decoded: Vec<u8> = if hdr_str.contains("/FlateDecode") {
            let mut dec = flate2::read::ZlibDecoder::new(stream_bytes);
            let mut buf = Vec::new();
            if dec
                .by_ref()
                .take(2 * 1024 * 1024)
                .read_to_end(&mut buf)
                .is_err()
            {
                pos = en + 9;
                continue;
            }
            buf
        } else {
            stream_bytes.to_vec()
        };

        if decoded.windows(2).any(|w| w == b"BT") {
            for p in extract_pdf_bt_text(&decoded) {
                total_chars += p.chars().count();
                chunks.push(p);
            }
        }
        if total_chars >= MAX_EXTRACT_CHARS {
            break;
        }
        pos = en + 9;
    }

    let text = chunks.join(" ").replace(" \n ", "\n").trim().to_string();
    let (final_text, _) = truncate_chars(&text, MAX_EXTRACT_CHARS);
    let stats = json!({ "pages": pages, "streams": streams, "title": title });
    if final_text.is_empty() {
        (
            String::new(),
            stats,
            "scanned_or_encoded",
            "PDF からテキストを直接抽出できませんでした（スキャン画像 PDF または独自フォント符号化の可能性があります）。".to_string(),
        )
    } else {
        let printable = final_text
            .chars()
            .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
            .count();
        let ratio = printable as f32 / final_text.chars().count().max(1) as f32;
        if ratio < 0.75 {
            (
                final_text,
                stats,
                "partial",
                "PDF の一部がカスタムフォント符号化のため文字化けしている可能性があります。"
                    .to_string(),
            )
        } else {
            (final_text, stats, "ok", String::new())
        }
    }
}

// ---------- Image & 3D Header Inspection ----------

fn image_dimensions(data: &[u8]) -> Option<(&'static str, u32, u32)> {
    // PNG
    if data.len() >= 24 && data.starts_with(b"\x89PNG\r\n\x1a\n") {
        let w = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
        let h = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
        return Some(("PNG", w, h));
    }
    // GIF
    if data.len() >= 10 && (data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a")) {
        let w = u32::from(u16::from_le_bytes([data[6], data[7]]));
        let h = u32::from(u16::from_le_bytes([data[8], data[9]]));
        return Some(("GIF", w, h));
    }
    // BMP
    if data.len() >= 26 && data.starts_with(b"BM") {
        let w = read_u32_le(data, 18)?;
        let h = read_u32_le(data, 22)?;
        return Some(("BMP", w, h));
    }
    // WebP (VP8X)
    if data.len() >= 30 && data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        if data.get(12..16) == Some(b"VP8X") {
            let w = 1 + u32::from_le_bytes([data[24], data[25], data[26], 0]);
            let h = 1 + u32::from_le_bytes([data[27], data[28], data[29], 0]);
            return Some(("WEBP", w, h));
        }
        return Some(("WEBP", 0, 0));
    }
    // JPEG SOF0/SOF2
    if data.len() >= 4 && data.starts_with(&[0xff, 0xd8]) {
        let mut i = 2usize;
        while i + 9 < data.len() {
            if data[i] != 0xff {
                i += 1;
                continue;
            }
            let marker = data[i + 1];
            if marker == 0xc0 || marker == 0xc2 {
                let h = u32::from(u16::from_be_bytes([data[i + 5], data[i + 6]]));
                let w = u32::from(u16::from_be_bytes([data[i + 7], data[i + 8]]));
                return Some(("JPEG", w, h));
            }
            let seg_len = u16::from_be_bytes([data[i + 2], data[i + 3]]) as usize;
            if seg_len < 2 {
                break;
            }
            i += 2 + seg_len;
        }
        return Some(("JPEG", 0, 0));
    }
    None
}

fn parse_3d_or_binary(data: &[u8], ext: &str) -> (Value, String) {
    if ext == ".stl" {
        if data.len() >= 84 && !(data.starts_with(b"solid") && data.len() < 4096) {
            let tris = read_u32_le(data, 80).unwrap_or(0) as usize;
            if 84 + tris.saturating_mul(50) <= data.len() {
                let mut mn = [f32::INFINITY; 3];
                let mut mx = [f32::NEG_INFINITY; 3];
                let step = (tris / 10_000).max(1);
                for i in (0..tris).step_by(step) {
                    let base = 84 + i * 50 + 12;
                    for v in 0..3 {
                        for axis in 0..3 {
                            if let Some(val) = read_f32_le(data, base + v * 12 + axis * 4) {
                                mn[axis] = mn[axis].min(val);
                                mx[axis] = mx[axis].max(val);
                            }
                        }
                    }
                }
                let size = [mx[0] - mn[0], mx[1] - mn[1], mx[2] - mn[2]];
                return (
                    json!({ "format": "STL (Binary)", "triangles": tris, "bbox": { "min": mn, "max": mx, "size": size } }),
                    format!("STL Binary: triangles={tris}"),
                );
            }
        }
        let txt = String::from_utf8_lossy(data);
        let tris = txt.matches("facet normal").count();
        return (
            json!({ "format": "STL (ASCII)", "triangles": tris }),
            format!("STL ASCII: triangles={tris}"),
        );
    }

    if ext == ".glb" && data.len() >= 20 && data.starts_with(b"glTF") {
        let ver = read_u32_le(data, 4).unwrap_or(0);
        let chunk_len = read_u32_le(data, 12).unwrap_or(0) as usize;
        let chunk_type = read_u32_le(data, 16).unwrap_or(0);
        let mut stats = json!({ "format": "GLB", "version": ver });
        if chunk_type == 0x4E4F534A {
            if let Some(slice) = data.get(20..20 + chunk_len) {
                if let Ok(v) = serde_json::from_slice::<Value>(slice) {
                    let meshes = v["meshes"].as_array().map(Vec::len).unwrap_or(0);
                    let nodes = v["nodes"].as_array().map(Vec::len).unwrap_or(0);
                    let materials = v["materials"].as_array().map(Vec::len).unwrap_or(0);
                    stats = json!({ "format": "GLB", "version": ver, "meshes": meshes, "nodes": nodes, "materials": materials });
                    return (stats, format!("GLB v{ver}: meshes={meshes}, nodes={nodes}"));
                }
            }
        }
        return (stats, format!("GLB v{ver}"));
    }

    if ext == ".obj" {
        let txt = String::from_utf8_lossy(data);
        let vs = txt.lines().filter(|l| l.starts_with("v ")).count();
        let fs = txt.lines().filter(|l| l.starts_with("f ")).count();
        return (
            json!({ "format": "OBJ", "vertices": vs, "faces": fs }),
            format!("OBJ: vertices={vs}, faces={fs}"),
        );
    }

    if ext == ".gguf" && data.len() >= 24 && data.starts_with(b"GGUF") {
        let ver = read_u32_le(data, 4).unwrap_or(0);
        let tensors = read_u64_le(data, 8).unwrap_or(0);
        let kvs = read_u64_le(data, 16).unwrap_or(0);
        return (
            json!({ "format": "GGUF", "version": ver, "tensor_count": tensors, "kv_count": kvs }),
            format!("GGUF v{ver}: tensors={tensors}, kv={kvs}"),
        );
    }

    if ext == ".blend"
        || data.starts_with(b"BLENDER")
        || data.starts_with(&[0x28, 0xB5, 0x2F, 0xFD])
    {
        let sig = crate::analyzers::detect_file_signature(data);
        if matches!(
            sig.label.as_str(),
            "blend" | "blend_gzip" | "zstd_or_blend_zstd"
        ) {
            let compression = match sig.label.as_str() {
                "blend_gzip" => "gzip",
                "zstd_or_blend_zstd" => "zstd",
                _ => "none",
            };
            let hdr = if sig.label == "blend" {
                String::from_utf8_lossy(&data[..data.len().min(17)]).to_string()
            } else {
                String::new()
            };
            return (
                json!({
                    "format": "Blender Scene",
                    "compression": compression,
                    "signature": sig.label,
                    "header": hdr,
                    "support_level": "header_only",
                    "note": "Compressed or uncompressed .blend detected. Use path-based inspection / LearnFileTool to run isolated read-only Blender CLI structural extraction.",
                }),
                format!("Blender .blend ファイル (compression={compression})"),
            );
        }
    }

    let hex: String = data
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ");
    (
        json!({ "format": "binary", "magic_hex": hex }),
        format!("バイナリ ({} B)", data.len()),
    )
}

/// Parses and structurally analyzes any supported file byte slice.
pub fn analyze_file_bytes(
    filename: &str,
    data: &[u8],
    mime_hint: Option<&str>,
) -> FileAnalysisReport {
    let safe_name = sanitize_filename(filename);
    let ext = Path::new(&safe_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .unwrap_or_default();
    let mime = mime_hint
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| guess_mime(&ext))
        .to_string();
    let content_hash = fnv1a_hex(data);

    let is_image = matches!(
        ext.as_str(),
        ".png" | ".jpg" | ".jpeg" | ".webp" | ".gif" | ".bmp"
    ) || mime.starts_with("image/");
    if is_image {
        let (fmt, w, h) = image_dimensions(data).unwrap_or(("IMAGE", 0, 0));
        let (data_url, note) = if data.len() <= MAX_INLINE_IMAGE_BYTES {
            let b64 = base64::engine::general_purpose::STANDARD.encode(data);
            (Some(format!("data:{mime};base64,{b64}")), String::new())
        } else {
            (
                None,
                "画像が 4 MiB を超えるためチャット inline Vision 送信は省略しました（保存原本あり）。"
                    .to_string(),
            )
        };
        return FileAnalysisReport {
            filename: safe_name.clone(),
            ext,
            mime_type: mime,
            size_bytes: data.len(),
            content_hash,
            kind: "image".to_string(),
            extraction_status: if data_url.is_some() {
                "vision_ready".to_string()
            } else {
                "metadata_only".to_string()
            },
            extraction_note: note,
            truncated: false,
            stats: json!({ "format": fmt, "width": w, "height": h }),
            outline: Vec::new(),
            summary: format!("画像 {safe_name} ({fmt}, {w}x{h}, {} B)", data.len()),
            preview: String::new(),
            text_extracted: String::new(),
            image_data_url: data_url,
        };
    }

    if matches!(ext.as_str(), ".docx" | ".xlsx" | ".pptx") {
        return match parse_ooxml(data, &ext) {
            Ok((raw_text, stats, status)) => {
                let (text_extracted, truncated) = truncate_chars(&raw_text, MAX_EXTRACT_CHARS);
                let est = estimate_tokens(&text_extracted);
                let preview: String = text_extracted.chars().take(1200).collect();
                FileAnalysisReport {
                    filename: safe_name.clone(),
                    ext: ext.clone(),
                    mime_type: mime,
                    size_bytes: data.len(),
                    content_hash,
                    kind: "document".to_string(),
                    extraction_status: status.to_string(),
                    extraction_note: String::new(),
                    truncated,
                    stats: json!({ "ooxml": stats, "chars": text_extracted.chars().count(), "est_tokens": est }),
                    outline: Vec::new(),
                    summary: format!(
                        "Office 文書 {safe_name} ({ext}, {} 文字, 約 {est} tok)",
                        text_extracted.chars().count()
                    ),
                    preview,
                    text_extracted,
                    image_data_url: None,
                }
            }
            Err(e) => FileAnalysisReport {
                filename: safe_name.clone(),
                ext,
                mime_type: mime,
                size_bytes: data.len(),
                content_hash,
                kind: "document".to_string(),
                extraction_status: "error".to_string(),
                extraction_note: format!("Office 解析エラー: {e}"),
                truncated: false,
                stats: json!({}),
                outline: Vec::new(),
                summary: format!("Office 文書 {safe_name} (解析エラー)"),
                preview: String::new(),
                text_extracted: String::new(),
                image_data_url: None,
            },
        };
    }

    if ext == ".pdf" {
        let (text_extracted, mut stats, status, note) = parse_pdf(data);
        let est = estimate_tokens(&text_extracted);
        if let Some(obj) = stats.as_object_mut() {
            obj.insert("chars".to_string(), json!(text_extracted.chars().count()));
            obj.insert("est_tokens".to_string(), json!(est));
        }
        let preview: String = text_extracted.chars().take(1200).collect();
        let pages = stats["pages"].as_u64().unwrap_or(0);
        return FileAnalysisReport {
            filename: safe_name.clone(),
            ext,
            mime_type: mime,
            size_bytes: data.len(),
            content_hash,
            kind: "pdf".to_string(),
            extraction_status: status.to_string(),
            extraction_note: note,
            truncated: false,
            stats,
            outline: Vec::new(),
            summary: format!(
                "PDF {safe_name} ({pages} ページ, 抽出 {} 文字 / 約 {est} tok)",
                text_extracted.chars().count()
            ),
            preview,
            text_extracted,
            image_data_url: None,
        };
    }

    if matches!(
        ext.as_str(),
        ".stl" | ".glb" | ".obj" | ".ply" | ".gguf" | ".blend"
    ) {
        let (stats, desc) = parse_3d_or_binary(data, &ext);
        return FileAnalysisReport {
            filename: safe_name.clone(),
            ext,
            mime_type: mime,
            size_bytes: data.len(),
            content_hash,
            kind: "model3d".to_string(),
            extraction_status: "metadata_only".to_string(),
            extraction_note: String::new(),
            truncated: false,
            stats,
            outline: Vec::new(),
            summary: format!("{safe_name} — {desc}"),
            preview: String::new(),
            text_extracted: String::new(),
            image_data_url: None,
        };
    }

    let probably_text = mime.starts_with("text/")
        || matches!(
            ext.as_str(),
            ".txt"
                | ".md"
                | ".markdown"
                | ".log"
                | ".csv"
                | ".tsv"
                | ".json"
                | ".jsonl"
                | ".yaml"
                | ".yml"
                | ".toml"
                | ".xml"
                | ".svg"
                | ".html"
                | ".htm"
                | ".css"
                | ".js"
                | ".ts"
                | ".tsx"
                | ".jsx"
                | ".py"
                | ".rs"
                | ".c"
                | ".h"
                | ".cpp"
                | ".hpp"
                | ".cu"
                | ".cuh"
                | ".ps1"
                | ".sh"
                | ".bat"
                | ".sql"
                | ".scad"
                | ".diff"
                | ".patch"
        )
        || !data[..data.len().min(4096)].contains(&0);

    if probably_text {
        let raw_text = String::from_utf8_lossy(data)
            .trim_start_matches('\u{feff}')
            .to_string();
        let lang = lang_for_ext(&ext);
        let lines = raw_text.lines().count();
        let words = raw_text.split_whitespace().count();
        let est = estimate_tokens(&raw_text);
        let mut outline = extract_outline(&raw_text, lang);
        let mut kind = if matches!(lang, "text" | "markdown") {
            "document"
        } else {
            "code"
        };
        let mut extracted = raw_text.clone();
        let mut stats = json!({
            "language": lang,
            "lines": lines,
            "chars": raw_text.chars().count(),
            "words": words,
            "est_tokens": est,
        });
        let summary;

        if ext == ".csv" || ext == ".tsv" {
            kind = "table";
            let t = analyze_table(&raw_text, if ext == ".tsv" { '\t' } else { ',' });
            summary = format!(
                "表データ {safe_name} ({} 行 × {} 列, 約 {est} tok)",
                t["rows"].as_u64().unwrap_or(0),
                t["columns"].as_u64().unwrap_or(0)
            );
            stats["table"] = t;
        } else if ext == ".json" {
            kind = "structured";
            match serde_json::from_str::<Value>(&raw_text) {
                Ok(v) => {
                    let depth = json_depth(&v, 1);
                    let root_type = match &v {
                        Value::Object(_) => "object",
                        Value::Array(_) => "array",
                        Value::String(_) => "string",
                        Value::Number(_) => "number",
                        Value::Bool(_) => "bool",
                        Value::Null => "null",
                    };
                    let keys: Vec<String> = v
                        .as_object()
                        .map(|m| m.keys().take(30).cloned().collect())
                        .unwrap_or_default();
                    stats["json"] = json!({ "valid": true, "root_type": root_type, "depth": depth, "keys": keys });
                    summary = format!("JSON {safe_name} ({root_type}, depth={depth}, {lines} 行)");
                }
                Err(e) => {
                    stats["json"] = json!({ "valid": false, "error": e.to_string() });
                    summary = format!("JSON {safe_name} (構文エラー: {e})");
                }
            }
        } else if ext == ".html" || ext == ".htm" {
            kind = "document";
            let ex = rag_tools::extract_structured_html(&raw_text, &safe_name, MAX_EXTRACT_CHARS);
            extracted = ex.text;
            stats["html_title"] = json!(ex.title);
            if outline.is_empty() {
                outline = vec![ex.title.clone()];
            }
            summary = format!(
                "HTML {safe_name} ({}, {} 文字)",
                ex.title,
                extracted.chars().count()
            );
        } else {
            summary = format!(
                "{} {safe_name} ({lines} 行, {} 文字, 約 {est} tok)",
                lang.to_ascii_uppercase(),
                raw_text.chars().count()
            );
        }

        let (text_extracted, truncated) = truncate_chars(&extracted, MAX_EXTRACT_CHARS);
        let preview: String = text_extracted.chars().take(1200).collect();
        return FileAnalysisReport {
            filename: safe_name,
            ext,
            mime_type: mime,
            size_bytes: data.len(),
            content_hash,
            kind: kind.to_string(),
            extraction_status: "ok".to_string(),
            extraction_note: String::new(),
            truncated,
            stats,
            outline,
            summary,
            preview,
            text_extracted,
            image_data_url: None,
        };
    }

    let (stats, desc) = parse_3d_or_binary(data, &ext);
    FileAnalysisReport {
        filename: safe_name.clone(),
        ext,
        mime_type: mime,
        size_bytes: data.len(),
        content_hash,
        kind: "binary".to_string(),
        extraction_status: "metadata_only".to_string(),
        extraction_note: String::new(),
        truncated: false,
        stats,
        outline: Vec::new(),
        summary: format!("{safe_name} — {desc}"),
        preview: String::new(),
        text_extracted: String::new(),
        image_data_url: None,
    }
}

fn resolve_target_file(args: &Value, ctx: &ToolContext) -> Result<(String, Vec<u8>, String)> {
    if let Some(uploaded) = args["upload_name"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    {
        let (display, bytes) = read_upload_bytes(&ctx.workspace, uploaded)?;
        return Ok((display, bytes, format!("upload://{uploaded}")));
    }
    let rel = args["path"]
        .as_str()
        .ok_or_else(|| anyhow!("Either 'path' or 'upload_name' is required"))?;
    let abs = ctx.resolve_path(rel, false)?;
    let bytes = std::fs::read(&abs)?;
    if bytes.len() > MAX_UPLOAD_BYTES {
        return Err(anyhow!(
            "File exceeds {MAX_UPLOAD_BYTES} bytes limit ({} bytes)",
            bytes.len()
        ));
    }
    let display = abs
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| rel.to_string());
    let uri = abs
        .strip_prefix(&ctx.workspace)
        .unwrap_or(&abs)
        .to_string_lossy()
        .replace('\\', "/");
    Ok((display, bytes, format!("file://{uri}")))
}

// ---------- Agent Tools: analyze_file & learn_file ----------

pub struct AnalyzeFileTool;

#[async_trait]
impl AgentTool for AnalyzeFileTool {
    fn name(&self) -> &'static str {
        "analyze_file"
    }

    fn description(&self) -> &'static str {
        "Analyze a workspace file or uploaded attachment (code, Markdown, CSV/TSV, JSON, HTML, PDF, DOCX/XLSX/PPTX, PNG/JPEG/WebP/GIF/BMP, STL/GLB/OBJ/GGUF/blend) and return structure, schema, metadata, and extracted text preview."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Workspace-relative file path" },
                "upload_name": { "type": "string", "description": "Stored filename inside .nine-agent/uploads/" },
                "include_text": { "type": "boolean", "description": "Include extracted text snippet (default: true)" }
            }
        })
    }

    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::Filesystem
    }

    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::None
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let (display, bytes, uri) = resolve_target_file(&args, ctx)?;
        let report = analyze_file_bytes(&display, &bytes, None);
        let include_text = args["include_text"].as_bool().unwrap_or(true);
        let mut out_val = json!({
            "uri": uri,
            "filename": report.filename,
            "kind": report.kind,
            "size_bytes": report.size_bytes,
            "extraction_status": report.extraction_status,
            "extraction_note": report.extraction_note,
            "summary": report.summary,
            "stats": report.stats,
            "outline": report.outline,
        });
        if include_text && !report.text_extracted.is_empty() {
            let (snippet, trunc) = truncate_chars(&report.text_extracted, 8_000);
            out_val["text_snippet"] = json!(snippet);
            out_val["snippet_truncated"] = json!(trunc);
        }
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&out_val)?))
    }
}

pub struct LearnFileTool;

/// Resolves a workspace-relative or uploads-directory file path with canonical containment checks.
pub fn resolve_contained_disk_path(
    workspace: &Path,
    rel_path: Option<&str>,
    upload_name: Option<&str>,
) -> Option<PathBuf> {
    let ws_canon = std::fs::canonicalize(workspace).ok()?;
    if let Some(rel) = rel_path.filter(|s| !s.trim().is_empty()) {
        let candidate = workspace.join(rel);
        if let Ok(canon) = std::fs::canonicalize(&candidate) {
            if canon.starts_with(&ws_canon) && canon.is_file() {
                return Some(canon);
            }
        }
    }
    if let Some(name) = upload_name.filter(|s| !s.trim().is_empty()) {
        let up_dir = uploads_dir(workspace);
        let up_canon = std::fs::canonicalize(&up_dir).ok()?;
        let candidate = up_dir.join(sanitize_filename(name));
        if let Ok(canon) = std::fs::canonicalize(&candidate) {
            if canon.starts_with(&up_canon) && canon.is_file() {
                return Some(canon);
            }
        }
    }
    None
}

/// Shared HR-02 / HR-03 enrichment helper routing `.blend` and 3D assets through specialized
/// analyzers exactly once to produce structured searchable `KnowledgeArtifact` content.
pub fn enrich_report_with_specialized_analyzer(
    rep: &mut FileAnalysisReport,
    disk_path: Option<&Path>,
    bytes: &[u8],
) {
    if !rep.text_extracted.trim().is_empty() && rep.kind != "model3d" {
        return;
    }
    if let Some(analyzer) = crate::analyzers::select_analyzer(&rep.filename, bytes) {
        if let Ok((insp, ex)) = analyzer.inspect_and_extract(&rep.filename, disk_path, bytes) {
            if insp.supported {
                let sum = analyzer.summarize(&insp, &ex);
                rep.text_extracted = format!(
                    "# Structured KnowledgeArtifact: {}\nAnalyzer: {}\nSummary: {}\n\n{}\n\nMeasured:\n{}\n\nEstimated:\n{}",
                    rep.filename,
                    insp.analyzer_id,
                    sum,
                    ex.text,
                    serde_json::to_string_pretty(&insp.measured).unwrap_or_default(),
                    serde_json::to_string_pretty(&insp.estimated).unwrap_or_default(),
                );
                rep.summary = sum;
                rep.extraction_status = "structural".to_string();
                return;
            }
        }
    }
    if rep.text_extracted.trim().is_empty()
        && rep.kind == "model3d"
        && rep.stats["format"] != "binary"
    {
        rep.text_extracted = format!(
            "# 3D Model Artifact: {}\nSummary: {}\nMetadata:\n{}",
            rep.filename,
            rep.summary,
            serde_json::to_string_pretty(&rep.stats).unwrap_or_default()
        );
        rep.extraction_status = "metadata_only".to_string();
    }
}

#[async_trait]
impl AgentTool for LearnFileTool {
    fn name(&self) -> &'static str {
        "learn_file"
    }

    fn description(&self) -> &'static str {
        "Parse and learn a workspace file or uploaded attachment (text, code, PDF, DOCX, XLSX, PPTX, CSV, JSON, HTML) into the local SQLite v3 Hybrid RAG knowledge base for persistent recall. Optionally pins a concise summary into memories."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Workspace-relative file path" },
                "upload_name": { "type": "string", "description": "Stored filename inside .nine-agent/uploads/" },
                "collection": { "type": "string", "description": "RAG collection name (default: 'default')" },
                "title": { "type": "string", "description": "Optional display title override" },
                "tags": { "type": "array", "items": { "type": "string" } },
                "pin_memory": { "type": "boolean", "description": "Also store a concise pinned summary in memories (default: false)" }
            }
        })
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

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let (display, bytes, uri) = resolve_target_file(&args, ctx)?;
        let mut report = analyze_file_bytes(&display, &bytes, None);

        let disk_path = resolve_contained_disk_path(
            &ctx.workspace,
            args.get("path").and_then(|v| v.as_str()),
            args.get("upload_name").and_then(|v| v.as_str()),
        );
        enrich_report_with_specialized_analyzer(&mut report, disk_path.as_deref(), &bytes);
        if report.text_extracted.trim().is_empty() {
            return Ok(ToolOutput::err(format!(
                "No extractable knowledge found in {} (status={}). {}",
                report.filename, report.extraction_status, report.extraction_note
            )));
        }
        let col = normalize_collection(args["collection"].as_str());
        let title = args["title"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&report.filename)
            .to_string();
        let tags: Vec<String> = args["tags"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let outcome = ctx.store.rag_upsert_document(RagDocInput {
            collection: col,
            source_type: "local_file".to_string(),
            source_uri: uri,
            title: title.clone(),
            content: report.text_extracted.clone(),
            tags: tags.clone(),
            chunk_size: None,
            chunk_overlap: None,
        })?;
        let mut memory_id = None;
        if args["pin_memory"].as_bool().unwrap_or(false) {
            let mem = ctx.store.memory_store(MemoryCreate {
                scope: ctx.workspace.to_string_lossy().to_string(),
                layer: "semantic".to_string(),
                category: "learned_file".to_string(),
                title: format!("学習済み: {title}"),
                content: format!(
                    "{}\n{}",
                    report.summary,
                    report.preview.chars().take(400).collect::<String>()
                ),
                tags,
                importance: 6,
                confidence: 0.9,
                source: "learn_file".to_string(),
                pinned: true,
                expires_at: None,
            })?;
            memory_id = Some(mem.id);
        }
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "learned": outcome,
            "summary": report.summary,
            "extraction_status": report.extraction_status,
            "pinned_memory_id": memory_id,
        }))?))
    }
}
