//! File system, ripgrep-style search, and Codex-style `apply_patch` tools with unified diff & undo checkpoints.

use crate::{AgentTool, ToolContext};
use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use ignore::WalkBuilder;
use nine_protocol::{ToolOutput, ToolRisk};
use regex::Regex;
use serde_json::{json, Value};
use similar::TextDiff;
use std::path::Path;

fn make_unified_diff(path_label: &str, old: &str, new: &str) -> String {
    TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{path_label}"), &format!("b/{path_label}"))
        .to_string()
}

pub struct ReadFileTool;
#[async_trait]
impl AgentTool for ReadFileTool {
    fn name(&self) -> &str {
        "read_file"
    }
    fn description(&self) -> &str {
        "Read a text file with 1-based line numbers. Supports optional start_line and end_line."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File path (relative to workspace or absolute)" },
                "start_line": { "type": "integer", "description": "1-based inclusive start line (optional)" },
                "end_line": { "type": "integer", "description": "1-based inclusive end line (optional)" }
            },
            "required": ["path"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let raw = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'path'"))?;
        let path = ctx.resolve_path(raw, false)?;
        let content = std::fs::read_to_string(&path)
            .with_context(|| format!("Failed to read {}", path.display()))?;
        let lines: Vec<&str> = content.lines().collect();
        let total = lines.len();
        let start = args
            .get("start_line")
            .and_then(|v| v.as_u64())
            .unwrap_or(1)
            .max(1) as usize;
        let end = args
            .get("end_line")
            .and_then(|v| v.as_u64())
            .unwrap_or((start + 399) as u64) as usize;
        let end = end.min(total);
        if start > total && total > 0 {
            return Ok(ToolOutput::ok(format!(
                "File {} has {total} lines (requested start_line={start}).",
                path.display()
            )));
        }
        let mut out = format!(
            "File: {} (showing lines {}..={} of {})\n",
            path.display(),
            start,
            end,
            total
        );
        for (idx, line) in lines
            .iter()
            .enumerate()
            .skip(start.saturating_sub(1))
            .take(end.saturating_sub(start) + 1)
        {
            out.push_str(&format!("{:>5} | {}\n", idx + 1, line));
            if out.len() > 40_000 {
                out.push_str("... [truncated at 40KB; pass start_line/end_line to read more]\n");
                break;
            }
        }
        Ok(ToolOutput::ok(out))
    }
}

pub struct WriteFileTool;
#[async_trait]
impl AgentTool for WriteFileTool {
    fn name(&self) -> &str {
        "write_file"
    }
    fn description(&self) -> &str {
        "Create or overwrite a file inside the workspace (records an automatic /undo checkpoint and returns unified diff)."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Workspace file path" },
                "content": { "type": "string", "description": "Full text content to write" }
            },
            "required": ["path", "content"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let raw = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'path'"))?;
        let content = args
            .get("content")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'content'"))?;
        let path = ctx.resolve_path(raw, true)?;
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        let cp = ctx
            .checkpoints
            .record_before_edit(&path, format!("write_file {raw}"));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, content)?;
        let diff = make_unified_diff(raw, &old, content);
        let mut out = ToolOutput::ok(format!(
            "Wrote {} ({} bytes, {} lines, checkpoint {}).",
            path.display(),
            content.len(),
            content.lines().count(),
            cp.id
        ));
        out.diff = Some(diff);
        Ok(out)
    }
}

pub struct EditFileTool;
#[async_trait]
impl AgentTool for EditFileTool {
    fn name(&self) -> &str {
        "edit_file"
    }
    fn description(&self) -> &str {
        "Replace an exact target snippet in an existing workspace file with replacement text (records /undo checkpoint and returns unified diff)."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Workspace file path" },
                "target": { "type": "string", "description": "Exact existing text to replace" },
                "replacement": { "type": "string", "description": "Replacement text" },
                "replace_all": { "type": "boolean", "description": "Replace all occurrences (default false: requires unique match)" }
            },
            "required": ["path", "target", "replacement"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let raw = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'path'"))?;
        let target = args
            .get("target")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'target'"))?;
        let replacement = args
            .get("replacement")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'replacement'"))?;
        let replace_all = args
            .get("replace_all")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let path = ctx.resolve_path(raw, true)?;
        let old = std::fs::read_to_string(&path)
            .with_context(|| format!("Failed to read {}", path.display()))?;
        let count = old.matches(target).count();
        if count == 0 {
            return Ok(ToolOutput::err(format!(
                "Target text not found in {}.",
                path.display()
            )));
        }
        if count > 1 && !replace_all {
            return Ok(ToolOutput::err(format!(
                "Target matched {count} times in {}. Provide more surrounding context or set replace_all=true.",
                path.display()
            )));
        }
        let new = if replace_all {
            old.replace(target, replacement)
        } else {
            old.replacen(target, replacement, 1)
        };
        let cp = ctx
            .checkpoints
            .record_before_edit(&path, format!("edit_file {raw}"));
        std::fs::write(&path, &new)?;
        let diff = make_unified_diff(raw, &old, &new);
        let mut out = ToolOutput::ok(format!(
            "Updated {} ({count} replacement(s), checkpoint {}).",
            path.display(),
            cp.id
        ));
        out.diff = Some(diff);
        Ok(out)
    }
}

/// Codex-style multi-file structured patch applier (`*** Begin Patch` ... `*** End Patch`).
pub struct ApplyPatchTool;
#[async_trait]
impl AgentTool for ApplyPatchTool {
    fn name(&self) -> &str {
        "apply_patch"
    }
    fn description(&self) -> &str {
        "Apply a Codex-style structured patch (`*** Begin Patch`, `*** Add File: <p>`, `*** Update File: <p>`, `*** Delete File: <p>`, `@@` hunks with `-`/`+`/` ` lines, `*** End Patch`)."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "patch": { "type": "string", "description": "Codex-style patch text" }
            },
            "required": ["patch"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let patch_txt = args
            .get("patch")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'patch'"))?;
        apply_codex_patch(patch_txt, ctx)
    }
}

pub fn apply_codex_patch(patch_txt: &str, ctx: &ToolContext) -> Result<ToolOutput> {
    let lines: Vec<&str> = patch_txt.lines().collect();
    let mut i = 0;
    while i < lines.len() && !lines[i].trim().starts_with("*** Begin Patch") {
        i += 1;
    }
    if i < lines.len() {
        i += 1;
    } else {
        i = 0;
    }

    let mut summary = Vec::new();
    let mut combined_diff = String::new();

    while i < lines.len() {
        let line = lines[i].trim();
        if line.starts_with("*** End Patch") {
            break;
        }
        if let Some(rel) = line.strip_prefix("*** Add File:") {
            let rel = rel.trim();
            i += 1;
            let mut body = Vec::new();
            while i < lines.len() && !lines[i].starts_with("*** ") {
                let l = lines[i];
                if let Some(rest) = l.strip_prefix('+') {
                    body.push(rest);
                } else {
                    body.push(l);
                }
                i += 1;
            }
            let path = ctx.resolve_path(rel, true)?;
            ctx.checkpoints
                .record_before_edit(&path, format!("apply_patch add {rel}"));
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let new_text = body.join("\n") + "\n";
            std::fs::write(&path, &new_text)?;
            combined_diff.push_str(&make_unified_diff(rel, "", &new_text));
            summary.push(format!("A {rel}"));
        } else if let Some(rel) = line.strip_prefix("*** Delete File:") {
            let rel = rel.trim();
            i += 1;
            let path = ctx.resolve_path(rel, true)?;
            if path.exists() {
                let old = std::fs::read_to_string(&path).unwrap_or_default();
                ctx.checkpoints
                    .record_before_edit(&path, format!("apply_patch delete {rel}"));
                std::fs::remove_file(&path)?;
                combined_diff.push_str(&make_unified_diff(rel, &old, ""));
                summary.push(format!("D {rel}"));
            }
        } else if let Some(rel) = line.strip_prefix("*** Update File:") {
            let rel = rel.trim();
            i += 1;
            let path = ctx.resolve_path(rel, true)?;
            let old = std::fs::read_to_string(&path)
                .with_context(|| format!("apply_patch cannot read {rel}"))?;
            let mut current = old.clone();
            let mut hunks: Vec<Vec<&str>> = Vec::new();
            let mut cur_hunk: Vec<&str> = Vec::new();
            while i < lines.len() && !lines[i].starts_with("*** ") {
                if lines[i].starts_with("@@") {
                    if !cur_hunk.is_empty() {
                        hunks.push(cur_hunk);
                        cur_hunk = Vec::new();
                    }
                } else {
                    cur_hunk.push(lines[i]);
                }
                i += 1;
            }
            if !cur_hunk.is_empty() {
                hunks.push(cur_hunk);
            }
            for hunk in hunks {
                let mut before = Vec::new();
                let mut after = Vec::new();
                for hl in hunk {
                    if let Some(r) = hl.strip_prefix('-') {
                        before.push(r);
                    } else if let Some(r) = hl.strip_prefix('+') {
                        after.push(r);
                    } else if let Some(r) = hl.strip_prefix(' ') {
                        before.push(r);
                        after.push(r);
                    } else {
                        before.push(hl);
                        after.push(hl);
                    }
                }
                let before_s = before.join("\n");
                let after_s = after.join("\n");
                if !current.contains(&before_s) {
                    return Ok(ToolOutput::err(format!(
                        "apply_patch hunk failed to match in {rel}:\n{before_s}"
                    )));
                }
                current = current.replacen(&before_s, &after_s, 1);
            }
            ctx.checkpoints
                .record_before_edit(&path, format!("apply_patch update {rel}"));
            std::fs::write(&path, &current)?;
            combined_diff.push_str(&make_unified_diff(rel, &old, &current));
            summary.push(format!("M {rel}"));
        } else {
            i += 1;
        }
    }

    if summary.is_empty() {
        return Ok(ToolOutput::err("No valid patch operations found in input."));
    }
    let mut out = ToolOutput::ok(format!("Patch applied cleanly:\n{}", summary.join("\n")));
    out.diff = Some(combined_diff);
    Ok(out)
}

pub struct ListDirTool;
#[async_trait]
impl AgentTool for ListDirTool {
    fn name(&self) -> &str {
        "list_dir"
    }
    fn description(&self) -> &str {
        "List files and subdirectories in a directory with sizes."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Directory path (default: workspace root)" }
            }
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let raw = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
        let dir = ctx.resolve_path(raw, false)?;
        let mut entries = Vec::new();
        for ent in
            std::fs::read_dir(&dir).with_context(|| format!("Cannot read dir {}", dir.display()))?
        {
            let ent = ent?;
            let meta = ent.metadata()?;
            let name = ent.file_name().to_string_lossy().to_string();
            if meta.is_dir() {
                entries.push(format!("[DIR]  {name}/"));
            } else {
                entries.push(format!("[FILE] {name} ({} B)", meta.len()));
            }
        }
        entries.sort();
        Ok(ToolOutput::ok(format!(
            "Directory: {}\n{}",
            dir.display(),
            entries.join("\n")
        )))
    }
}

pub struct FindFilesTool;
#[async_trait]
impl AgentTool for FindFilesTool {
    fn name(&self) -> &str {
        "find_files"
    }
    fn description(&self) -> &str {
        "Find files under workspace matching a substring or regex pattern (respects .gitignore)."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string", "description": "Case-insensitive filename substring or regex" },
                "path": { "type": "string", "description": "Subdirectory to search (default: workspace root)" },
                "max_results": { "type": "integer", "description": "Max files to return (default 80)" }
            },
            "required": ["pattern"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let pat = args.get("pattern").and_then(|v| v.as_str()).unwrap_or("");
        let root_raw = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
        let max_res = args
            .get("max_results")
            .and_then(|v| v.as_u64())
            .unwrap_or(80) as usize;
        let root = ctx.resolve_path(root_raw, false)?;
        let re = Regex::new(&format!("(?i){pat}")).ok().or_else(|| {
            let glob_re = format!(
                "(?i){}",
                regex::escape(pat).replace(r"\*", ".*").replace(r"\?", ".")
            );
            Regex::new(&glob_re).ok()
        });
        let pat_lc = pat.to_ascii_lowercase();

        let mut matches = Vec::new();
        for dent in WalkBuilder::new(&root)
            .max_depth(Some(10))
            .build()
            .flatten()
        {
            if !dent.file_type().map(|t| t.is_file()).unwrap_or(false) {
                continue;
            }
            let p = dent.path();
            let rel = p
                .strip_prefix(&root)
                .unwrap_or(p)
                .to_string_lossy()
                .to_string();
            let hit = re
                .as_ref()
                .map(|r| r.is_match(&rel))
                .unwrap_or_else(|| rel.to_ascii_lowercase().contains(&pat_lc));
            if hit {
                matches.push(rel);
                if matches.len() >= max_res {
                    break;
                }
            }
        }
        Ok(ToolOutput::ok(format!(
            "Found {} file(s):\n{}",
            matches.len(),
            matches.join("\n")
        )))
    }
}

pub struct GrepSearchTool;
#[async_trait]
impl AgentTool for GrepSearchTool {
    fn name(&self) -> &str {
        "grep_search"
    }
    fn description(&self) -> &str {
        "Search text/regex across workspace source files (respects .gitignore) returning file:line matches."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Regex or literal text to search" },
                "path": { "type": "string", "description": "Directory or file to search (default: workspace root)" },
                "case_sensitive": { "type": "boolean", "description": "Default false" },
                "max_matches": { "type": "integer", "description": "Default 60" }
            },
            "required": ["query"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'query'"))?;
        let root_raw = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
        let cs = args
            .get("case_sensitive")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let max_m = args
            .get("max_matches")
            .and_then(|v| v.as_u64())
            .unwrap_or(60) as usize;
        let root = ctx.resolve_path(root_raw, false)?;
        let re = if cs {
            Regex::new(query).or_else(|_| Regex::new(&regex::escape(query)))?
        } else {
            Regex::new(&format!("(?i){query}"))
                .or_else(|_| Regex::new(&format!("(?i){}", regex::escape(query))))?
        };

        let mut hits = Vec::new();
        let search_one = |p: &Path, hits: &mut Vec<String>| {
            if let Ok(meta) = p.metadata() {
                if meta.len() > 2 * 1024 * 1024 {
                    return;
                }
            }
            if let Ok(text) = std::fs::read_to_string(p) {
                let rel = p
                    .strip_prefix(&ctx.workspace)
                    .unwrap_or(p)
                    .to_string_lossy();
                for (idx, line) in text.lines().enumerate() {
                    if re.is_match(line) {
                        let clipped: String = line.chars().take(180).collect();
                        hits.push(format!("{rel}:{}: {clipped}", idx + 1));
                        if hits.len() >= max_m {
                            return;
                        }
                    }
                }
            }
        };

        if root.is_file() {
            search_one(&root, &mut hits);
        } else {
            for dent in WalkBuilder::new(&root)
                .max_depth(Some(10))
                .build()
                .flatten()
            {
                if dent.file_type().map(|t| t.is_file()).unwrap_or(false) {
                    search_one(dent.path(), &mut hits);
                    if hits.len() >= max_m {
                        break;
                    }
                }
            }
        }
        Ok(ToolOutput::ok(format!(
            "Matches ({}):\n{}",
            hits.len(),
            hits.join("\n")
        )))
    }
}
