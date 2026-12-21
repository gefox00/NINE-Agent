//! Agent tools for persistent SQLite + FTS5 Memory Management.

use crate::{AgentTool, ToolContext};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use nine_protocol::{ToolOutput, ToolRisk};
use serde_json::{json, Value};

pub struct MemoryStoreTool;
#[async_trait]
impl AgentTool for MemoryStoreTool {
    fn name(&self) -> &str {
        "memory_store"
    }
    fn description(&self) -> &str {
        "Persist a long-term memory entry (fact, decision, preference, codebase insight, or error fix) in SQLite FTS5. Set pinned=true to auto-inject into future prompts."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "title": { "type": "string" },
                "content": { "type": "string" },
                "category": { "type": "string", "enum": ["fact", "decision", "preference", "codebase", "error_fix", "procedure"] },
                "tags": { "type": "array", "items": { "type": "string" } },
                "importance": { "type": "integer", "minimum": 1, "maximum": 10 },
                "pinned": { "type": "boolean" },
                "scope": { "type": "string", "description": "'global' or omit for current workspace" }
            },
            "required": ["title", "content"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let title = args
            .get("title")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'title'"))?;
        let content = args
            .get("content")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'content'"))?;
        let category = args
            .get("category")
            .and_then(|v| v.as_str())
            .unwrap_or("fact");
        let scope = args
            .get("scope")
            .and_then(|v| v.as_str())
            .unwrap_or(&ctx.memory_scope);
        let importance = args.get("importance").and_then(|v| v.as_i64()).unwrap_or(6) as i32;
        let pinned = args
            .get("pinned")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let tags: Vec<String> = args
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        let entry = ctx
            .store
            .memory_store(scope, category, title, content, &tags, importance, pinned)?;
        Ok(ToolOutput::ok(format!(
            "Saved memory #{} [{}|{}] '{}' (importance={}, pinned={})",
            entry.id, entry.scope, entry.category, entry.title, entry.importance, entry.pinned
        )))
    }
}

pub struct MemorySearchTool;
#[async_trait]
impl AgentTool for MemorySearchTool {
    fn name(&self) -> &str {
        "memory_search"
    }
    fn description(&self) -> &str {
        "Search long-term agent memories using FTS5 BM25 + Japanese substring fallback."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string" },
                "category": { "type": "string" },
                "limit": { "type": "integer", "description": "Default 10" }
            },
            "required": ["query"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
        let cat = args.get("category").and_then(|v| v.as_str());
        let lim = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
        let hits = ctx
            .store
            .memory_search(q, Some(&ctx.memory_scope), cat, lim)?;
        if hits.is_empty() {
            return Ok(ToolOutput::ok("No matching memories found."));
        }
        let mut out = format!("Found {} memory entries:\n", hits.len());
        for m in hits {
            let pin = if m.pinned { " [PINNED]" } else { "" };
            out.push_str(&format!(
                "- #{} [{}|{}|imp={}]{} {}: {}\n",
                m.id, m.scope, m.category, m.importance, pin, m.title, m.content
            ));
        }
        Ok(ToolOutput::ok(out))
    }
}

pub struct MemoryListTool;
#[async_trait]
impl AgentTool for MemoryListTool {
    fn name(&self) -> &str {
        "memory_list"
    }
    fn description(&self) -> &str {
        "List recent/pinned long-term memories."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "limit": { "type": "integer", "description": "Default 20" } }
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let lim = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
        let items = ctx.store.memory_list(Some(&ctx.memory_scope), lim)?;
        if items.is_empty() {
            return Ok(ToolOutput::ok("Memory bank is empty."));
        }
        let mut out = format!("Memories ({}):\n", items.len());
        for m in items {
            let pin = if m.pinned { " [PINNED]" } else { "" };
            out.push_str(&format!(
                "- #{} [{}]{} {}: {}\n",
                m.id, m.category, pin, m.title, m.content
            ));
        }
        Ok(ToolOutput::ok(out))
    }
}

pub struct MemoryDeleteTool;
#[async_trait]
impl AgentTool for MemoryDeleteTool {
    fn name(&self) -> &str {
        "memory_delete"
    }
    fn description(&self) -> &str {
        "Delete a memory entry by numeric ID."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "id": { "type": "integer" } },
            "required": ["id"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let id = args
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| anyhow!("missing 'id'"))?;
        let deleted = ctx.store.memory_delete(id)?;
        Ok(ToolOutput::ok(if deleted {
            format!("Deleted memory #{id}.")
        } else {
            format!("Memory #{id} not found.")
        }))
    }
}
