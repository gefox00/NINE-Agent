//! Canonical §16 Sept Knowledge, Attachment, Memory, Skill, and Experience tools.
//! Deduplicated against existing `analyze_file`, `learn_file`, `memory_store`, `memory_search`, `rag_*`.

use crate::analyzers::{detect_file_signature, select_analyzer};
use crate::file_intel::{list_uploads, read_upload_bytes};
use crate::skills;
use crate::{AgentTool, ToolContext};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use nine_memory::knowledge::{
    extract_basic_entities, wrap_untrusted_reference_xml, KnowledgeMetadataUpdate,
    KnowledgeSearchOptions,
};
use nine_memory::{ExperienceInput, RagDocInput};
use nine_protocol::{ExperienceStatus, SideEffectClass, ToolCategory, ToolOutput, ToolRisk};
use serde_json::{json, Value};

// ---------- Attachment Tools ----------

pub struct AttachmentListTool;
#[async_trait]
impl AgentTool for AttachmentListTool {
    fn name(&self) -> &str {
        "attachment_list"
    }
    fn description(&self) -> &str {
        "List uploaded attachments registered for the workspace."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Filesystem
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "session_id": { "type": "string" } } })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let sid = args.get("session_id").and_then(|v| v.as_str());
        let reg = ctx.store.attachment_list(sid, None, 100)?;
        let files = list_uploads(&ctx.workspace);
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "registered": reg,
            "uploads_dir_files": files,
        }))?))
    }
}

pub struct AttachmentInspectTool;
#[async_trait]
impl AgentTool for AttachmentInspectTool {
    fn name(&self) -> &str {
        "attachment_inspect"
    }
    fn description(&self) -> &str {
        "Inspect an uploaded attachment's signature, structure, and measured vs estimated metrics."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Filesystem
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "stored_name": { "type": "string" } }, "required": ["stored_name"] })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let stored = args
            .get("stored_name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'stored_name'"))?;
        let (fname, bytes) = read_upload_bytes(&ctx.workspace, stored)?;
        let full_path = crate::file_intel::uploads_dir(&ctx.workspace)
            .join(crate::file_intel::sanitize_filename(stored));
        if let Some(a) = select_analyzer(&fname, &bytes) {
            let insp = a.inspect(&fname, Some(&full_path), &bytes)?;
            return Ok(ToolOutput::ok(serde_json::to_string_pretty(&insp)?));
        }
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "filename": fname,
            "size_bytes": bytes.len(),
            "signature": detect_file_signature(&bytes),
        }))?))
    }
}

pub struct AttachmentPreviewTool;
#[async_trait]
impl AgentTool for AttachmentPreviewTool {
    fn name(&self) -> &str {
        "attachment_preview"
    }
    fn description(&self) -> &str {
        "Return a safe text preview or metadata summary of an uploaded attachment."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Filesystem
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "stored_name": { "type": "string" } }, "required": ["stored_name"] })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let stored = args
            .get("stored_name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'stored_name'"))?;
        let (fname, bytes) = read_upload_bytes(&ctx.workspace, stored)?;
        let rep = crate::file_intel::analyze_file_bytes(&fname, &bytes, None);
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "filename": rep.filename,
            "kind": rep.kind,
            "summary": rep.summary,
            "preview": rep.preview,
            "extraction_status": rep.extraction_status,
        }))?))
    }
}

pub struct AttachmentExtractTool;
#[async_trait]
impl AgentTool for AttachmentExtractTool {
    fn name(&self) -> &str {
        "attachment_extract"
    }
    fn description(&self) -> &str {
        "Extract structured text, outline, and symbol chunks from an uploaded attachment."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Filesystem
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "stored_name": { "type": "string" } }, "required": ["stored_name"] })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let stored = args
            .get("stored_name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'stored_name'"))?;
        let (fname, bytes) = read_upload_bytes(&ctx.workspace, stored)?;
        let full_path = crate::file_intel::uploads_dir(&ctx.workspace)
            .join(crate::file_intel::sanitize_filename(stored));
        if let Some(a) = select_analyzer(&fname, &bytes) {
            let ex = a.extract(&fname, Some(&full_path), &bytes)?;
            return Ok(ToolOutput::ok(serde_json::to_string_pretty(&ex)?));
        }
        let rep = crate::file_intel::analyze_file_bytes(&fname, &bytes, None);
        Ok(ToolOutput::ok(rep.text_extracted))
    }
}

// ---------- Knowledge Base v4 Tools ----------

pub struct KnowledgeIngestTool;
#[async_trait]
impl AgentTool for KnowledgeIngestTool {
    fn name(&self) -> &str {
        "knowledge_ingest"
    }
    fn description(&self) -> &str {
        "Ingest text/document into Knowledge Base v4 with provenance, entities, and optional OpenVINO neural embeddings."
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
                "title": { "type": "string" },
                "content": { "type": "string" },
                "source_uri": { "type": "string" },
                "collection": { "type": "string" },
                "tags": { "type": "array", "items": { "type": "string" } },
                "trust_status": { "type": "string" }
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
        let col = args
            .get("collection")
            .and_then(|v| v.as_str())
            .unwrap_or("default");
        let uri = args
            .get("source_uri")
            .and_then(|v| v.as_str())
            .unwrap_or(title);
        let trust = args
            .get("trust_status")
            .and_then(|v| v.as_str())
            .unwrap_or("untrusted_reference");
        let tags: Vec<String> = args
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();

        let out = ctx.store.rag_upsert_document(RagDocInput {
            collection: col.into(),
            source_type: "note".into(),
            source_uri: uri.into(),
            title: title.into(),
            content: content.into(),
            tags,
            chunk_size: None,
            chunk_overlap: None,
        })?;
        let ws = ctx.workspace.display().to_string();
        let summary: String = content.chars().take(240).collect();
        ctx.store
            .knowledge_attach_provenance(nine_memory::knowledge::ProvenanceInput {
                doc_id: out.doc_id,
                workspace: &ws,
                owner: "user",
                trust_status: trust,
                summary: &summary,
                is_summary: false,
                expires_at: None,
            })?;
        let entities = extract_basic_entities(content);
        if !entities.is_empty() {
            ctx.store
                .knowledge_store_entities_and_relations(out.doc_id, &entities, &[])?;
        }
        // Best-effort OpenVINO NPU neural embedding via NINE-Core (never fails ingestion if offline)
        let mut embedded = 0usize;
        if let Ok(missing) = ctx.store.knowledge_chunks_missing_embedding(
            Some(out.doc_id),
            "sentence-transformers/all-MiniLM-L6-v2",
            64,
        ) {
            if !missing.is_empty() {
                let texts: Vec<String> = missing.iter().map(|(_, t)| t.clone()).collect();
                if let Ok(emb) = ctx.llm_client.embed_texts(&texts).await {
                    let pairs: Vec<(i64, Vec<f32>)> = missing
                        .into_iter()
                        .zip(emb.embeddings)
                        .map(|((id, _), v)| (id, v))
                        .collect();
                    embedded = ctx
                        .store
                        .knowledge_store_external_embeddings(&emb.model, &pairs)
                        .unwrap_or(0);
                }
            }
        }
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "outcome": out,
            "entities_extracted": entities.len(),
            "neural_embeddings_stored": embedded,
        }))?))
    }
}

pub struct KnowledgeSearchTool;
#[async_trait]
impl AgentTool for KnowledgeSearchTool {
    fn name(&self) -> &str {
        "knowledge_search"
    }
    fn description(&self) -> &str {
        "Hybrid RRF search (FTS5 + CJK 256d + OpenVINO neural 384d + entities) returning mandatory citations wrapped as untrusted reference data."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Research
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string" },
                "collection": { "type": "string" },
                "top_k": { "type": "integer" }
            },
            "required": ["query"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let q = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'query'"))?;
        let col = args
            .get("collection")
            .and_then(|v| v.as_str())
            .map(String::from);
        let top_k = args
            .get("top_k")
            .and_then(|v| v.as_u64())
            .unwrap_or(6)
            .clamp(1, 20) as usize;
        let q_emb = ctx.llm_client.embed_texts(&[q.to_string()]).await.ok();
        let opts = KnowledgeSearchOptions {
            query: q.into(),
            collection: col,
            workspace: Some(ctx.workspace.display().to_string()),
            top_k,
            use_rrf: true,
            query_embedding: q_emb.as_ref().and_then(|r| r.embeddings.first().cloned()),
            query_embedding_model: q_emb.map(|r| r.model),
            ..Default::default()
        };
        let citations = ctx.store.knowledge_search(&opts)?;
        if citations.is_empty() {
            return Ok(ToolOutput::ok("No matching knowledge entries found."));
        }
        let xml = wrap_untrusted_reference_xml(&citations);
        Ok(ToolOutput::ok(format!(
            "{xml}\n\nCitations JSON:\n{}",
            serde_json::to_string_pretty(&citations)?
        )))
    }
}

pub struct KnowledgeFetchTool;
#[async_trait]
impl AgentTool for KnowledgeFetchTool {
    fn name(&self) -> &str {
        "knowledge_fetch"
    }
    fn description(&self) -> &str {
        "Fetch full document provenance, entities, and chunks by doc_id."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Research
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "doc_id": { "type": "integer" } }, "required": ["doc_id"] })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let id = args
            .get("doc_id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| anyhow!("missing 'doc_id'"))?;
        match ctx.store.knowledge_fetch(id)? {
            Some(d) => Ok(ToolOutput::ok(serde_json::to_string_pretty(&d)?)),
            None => Ok(ToolOutput::err(format!("Document #{id} not found"))),
        }
    }
}

pub struct KnowledgeUpdateTool;
#[async_trait]
impl AgentTool for KnowledgeUpdateTool {
    fn name(&self) -> &str {
        "knowledge_update"
    }
    fn description(&self) -> &str {
        "Update metadata (title, summary, tags, trust_status, expires_at) of a Knowledge Base document."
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
                "doc_id": { "type": "integer" },
                "title": { "type": "string" },
                "summary": { "type": "string" },
                "tags": { "type": "array", "items": { "type": "string" } },
                "trust_status": { "type": "string" },
                "expires_at": { "type": "string" }
            },
            "required": ["doc_id"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let id = args
            .get("doc_id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| anyhow!("missing 'doc_id'"))?;
        let upd = KnowledgeMetadataUpdate {
            title: args.get("title").and_then(|v| v.as_str()).map(String::from),
            summary: args
                .get("summary")
                .and_then(|v| v.as_str())
                .map(String::from),
            tags: args.get("tags").and_then(|v| v.as_array()).map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            }),
            trust_status: args
                .get("trust_status")
                .and_then(|v| v.as_str())
                .map(String::from),
            visibility: None,
            expires_at: args
                .get("expires_at")
                .and_then(|v| v.as_str())
                .map(String::from),
        };
        let ok = ctx.store.knowledge_update_metadata(id, upd)?;
        Ok(ToolOutput {
            ok,
            content: if ok {
                format!("Updated doc #{id}")
            } else {
                format!("Doc #{id} not found")
            },
            diff: None,
            artifact_path: None,
            metadata: None,
        })
    }
}

pub struct KnowledgeReindexTool;
#[async_trait]
impl AgentTool for KnowledgeReindexTool {
    fn name(&self) -> &str {
        "knowledge_reindex"
    }
    fn description(&self) -> &str {
        "Backfill missing OpenVINO neural embeddings for chunks using NINE-Core `/nine/embeddings`."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Research
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "doc_id": { "type": "integer" }, "limit": { "type": "integer" } } })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let doc_id = args.get("doc_id").and_then(|v| v.as_i64());
        let lim = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(64)
            .clamp(1, 64) as usize;
        let model = "sentence-transformers/all-MiniLM-L6-v2";
        let missing = ctx
            .store
            .knowledge_chunks_missing_embedding(doc_id, model, lim)?;
        if missing.is_empty() {
            return Ok(ToolOutput::ok(
                "All selected chunks already have neural embeddings.",
            ));
        }
        let texts: Vec<String> = missing.iter().map(|(_, t)| t.clone()).collect();
        let emb = ctx.llm_client.embed_texts(&texts).await?;
        let pairs: Vec<(i64, Vec<f32>)> = missing
            .into_iter()
            .zip(emb.embeddings)
            .map(|((id, _), v)| (id, v))
            .collect();
        let stored = ctx
            .store
            .knowledge_store_external_embeddings(&emb.model, &pairs)?;
        Ok(ToolOutput::ok(format!(
            "Indexed {stored} chunks on {} ({}) in {:.1} ms.",
            emb.backend, emb.device, emb.latency_ms
        )))
    }
}

pub struct KnowledgeCollectionsTool;
#[async_trait]
impl AgentTool for KnowledgeCollectionsTool {
    fn name(&self) -> &str {
        "knowledge_collections"
    }
    fn description(&self) -> &str {
        "List Knowledge Base collections and document counts."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Research
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }
    async fn execute(&self, _args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        Ok(ToolOutput::ok(serde_json::to_string_pretty(
            &ctx.store.rag_stats()?.collections,
        )?))
    }
}

pub struct KnowledgeStatsTool;
#[async_trait]
impl AgentTool for KnowledgeStatsTool {
    fn name(&self) -> &str {
        "knowledge_stats"
    }
    fn description(&self) -> &str {
        "Return Knowledge Base v4 statistics (docs, chunks, neural embeddings, entities, sources, experiences, attachments)."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Research
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }
    async fn execute(&self, _args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        Ok(ToolOutput::ok(serde_json::to_string_pretty(
            &ctx.store.knowledge_v4_stats()?,
        )?))
    }
}

// ---------- Memory Management Extras ----------

pub struct MemoryUpdateTool;
#[async_trait]
impl AgentTool for MemoryUpdateTool {
    fn name(&self) -> &str {
        "memory_update"
    }
    fn description(&self) -> &str {
        "Update an existing memory entry by id."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Memory
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::MemoryWrite
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "id": { "type": "integer" },
                "title": { "type": "string" },
                "content": { "type": "string" },
                "importance": { "type": "integer" },
                "pinned": { "type": "boolean" }
            },
            "required": ["id"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let id = args
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| anyhow!("missing 'id'"))?;
        match ctx.store.memory_update(
            id,
            args.get("title").and_then(|v| v.as_str()),
            args.get("content").and_then(|v| v.as_str()),
            args.get("importance")
                .and_then(|v| v.as_i64())
                .map(|n| n as i32),
            args.get("pinned").and_then(|v| v.as_bool()),
        )? {
            Some(m) => Ok(ToolOutput::ok(format!(
                "Updated memory #{}: {}",
                m.id, m.title
            ))),
            None => Ok(ToolOutput::err(format!("Memory #{id} not found"))),
        }
    }
}

pub struct MemoryForgetTool;
#[async_trait]
impl AgentTool for MemoryForgetTool {
    fn name(&self) -> &str {
        "memory_forget"
    }
    fn description(&self) -> &str {
        "Delete (forget) a memory entry by id."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Memory
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::MemoryWrite
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "id": { "type": "integer" } }, "required": ["id"] })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let id = args
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| anyhow!("missing 'id'"))?;
        let ok = ctx.store.memory_forget(id)?;
        Ok(ToolOutput {
            ok,
            content: if ok {
                format!("Forgot memory #{id}")
            } else {
                format!("Memory #{id} not found")
            },
            diff: None,
            artifact_path: None,
            metadata: None,
        })
    }
}

pub struct MemoryConflictsTool;
#[async_trait]
impl AgentTool for MemoryConflictsTool {
    fn name(&self) -> &str {
        "memory_conflicts"
    }
    fn description(&self) -> &str {
        "Detect superseded chains and active content divergences across memory scopes."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Memory
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "scope": { "type": "string" } } })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let scope = args.get("scope").and_then(|v| v.as_str());
        Ok(ToolOutput::ok(serde_json::to_string_pretty(
            &ctx.store.memory_conflicts(scope)?,
        )?))
    }
}

// ---------- Dynamic Skill Tools ----------

pub struct SkillSearchTool;
#[async_trait]
impl AgentTool for SkillSearchTool {
    fn name(&self) -> &str {
        "skill_search"
    }
    fn description(&self) -> &str {
        "Search available dynamic skills by summary/tags/triggers (progressive disclosure)."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Core
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string" },
                "include_inactive": { "type": "boolean" }
            }
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
        let inc = args
            .get("include_inactive")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        Ok(ToolOutput::ok(serde_json::to_string_pretty(
            &skills::search_skills(&ctx.workspace, q, inc),
        )?))
    }
}

pub struct SkillInspectTool;
#[async_trait]
impl AgentTool for SkillInspectTool {
    fn name(&self) -> &str {
        "skill_inspect"
    }
    fn description(&self) -> &str {
        "Inspect a skill's manifest, revisions, scripts, and references."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Core
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"] })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'id'"))?;
        let data = skills::read_skill_payload(&ctx.workspace, id).map_err(|e| anyhow!(e))?;
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&data)?))
    }
}

pub struct SkillLoadTool;
#[async_trait]
impl AgentTool for SkillLoadTool {
    fn name(&self) -> &str {
        "skill_load"
    }
    fn description(&self) -> &str {
        "Load a skill's full SKILL.md procedure on demand (does not alter permissions)."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Core
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"] })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'id'"))?;
        let data = skills::read_skill_payload(&ctx.workspace, id).map_err(|e| anyhow!(e))?;
        Ok(ToolOutput::ok(
            data.get("skill_md")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        ))
    }
}

pub struct SkillCreateTool;
#[async_trait]
impl AgentTool for SkillCreateTool {
    fn name(&self) -> &str {
        "skill_create"
    }
    fn description(&self) -> &str {
        "Create a new skill draft under skills/<id>/ (always starts as 'draft'; never auto-activates)."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Core
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::WorkspaceFile
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "id": { "type": "string" },
                "name": { "type": "string" },
                "description": { "type": "string" },
                "skill_md": { "type": "string" },
                "tags": { "type": "array", "items": { "type": "string" } },
                "triggers": { "type": "array", "items": { "type": "string" } },
                "source": { "type": "string" }
            },
            "required": ["id", "description", "skill_md"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'id'"))?;
        let name = args.get("name").and_then(|v| v.as_str()).unwrap_or(id);
        let desc = args
            .get("description")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'description'"))?;
        let md = args
            .get("skill_md")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'skill_md'"))?;
        let tags = args
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let triggers = args
            .get("triggers")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let src = args
            .get("source")
            .and_then(|v| v.as_str())
            .unwrap_or("agent");
        let m = skills::create_skill_scaffold(
            &ctx.workspace,
            skills::SkillCreateInput {
                id_raw: id,
                name,
                description: desc,
                skill_md: md,
                tags,
                triggers,
                source: src,
            },
        )
        .map_err(|e| anyhow!(e))?;
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&m)?))
    }
}

pub struct SkillValidateTool;
#[async_trait]
impl AgentTool for SkillValidateTool {
    fn name(&self) -> &str {
        "skill_validate"
    }
    fn description(&self) -> &str {
        "Validate a skill manifest, structure, and policy-escalation safety."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Core
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"] })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'id'"))?;
        let rep = skills::validate_skill(&ctx.workspace, id).map_err(|e| anyhow!(e))?;
        Ok(ToolOutput {
            ok: rep.valid,
            content: serde_json::to_string_pretty(&rep)?,
            diff: None,
            artifact_path: None,
            metadata: None,
        })
    }
}

pub struct SkillTestTool;
#[async_trait]
impl AgentTool for SkillTestTool {
    fn name(&self) -> &str {
        "skill_test"
    }
    fn description(&self) -> &str {
        "Run structural sandbox checks on a skill and record the outcome."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Core
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"] })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'id'"))?;
        let rep = skills::validate_skill(&ctx.workspace, id).map_err(|e| anyhow!(e))?;
        let m =
            skills::record_skill_outcome(&ctx.workspace, id, rep.valid).map_err(|e| anyhow!(e))?;
        Ok(ToolOutput {
            ok: rep.valid,
            content: serde_json::to_string_pretty(&json!({ "validation": rep, "manifest": m }))?,
            diff: None,
            artifact_path: None,
            metadata: None,
        })
    }
}

pub struct SkillUpdateTool;
#[async_trait]
impl AgentTool for SkillUpdateTool {
    fn name(&self) -> &str {
        "skill_update"
    }
    fn description(&self) -> &str {
        "Update a skill's description, SKILL.md, or script while snapshotting a rollback revision."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Core
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::WorkspaceFile
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "id": { "type": "string" },
                "description": { "type": "string" },
                "skill_md": { "type": "string" },
                "script_name": { "type": "string" },
                "script_content": { "type": "string" },
                "note": { "type": "string" }
            },
            "required": ["id"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'id'"))?;
        let script = match (
            args.get("script_name").and_then(|v| v.as_str()),
            args.get("script_content").and_then(|v| v.as_str()),
        ) {
            (Some(n), Some(c)) => Some((n, c)),
            _ => None,
        };
        let m = skills::update_skill(
            &ctx.workspace,
            id,
            args.get("description").and_then(|v| v.as_str()),
            args.get("skill_md").and_then(|v| v.as_str()),
            script,
            args.get("note").and_then(|v| v.as_str()).unwrap_or(""),
        )
        .map_err(|e| anyhow!(e))?;
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&m)?))
    }
}

pub struct SkillRollbackTool;
#[async_trait]
impl AgentTool for SkillRollbackTool {
    fn name(&self) -> &str {
        "skill_rollback"
    }
    fn description(&self) -> &str {
        "Rollback a skill to a previously saved revision number."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Core
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::WorkspaceFile
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "id": { "type": "string" }, "revision": { "type": "integer" } },
            "required": ["id", "revision"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'id'"))?;
        let rev = args
            .get("revision")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| anyhow!("missing 'revision'"))? as u32;
        let m = skills::rollback_skill(&ctx.workspace, id, rev).map_err(|e| anyhow!(e))?;
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&m)?))
    }
}

// ---------- Experience Learning Tools ----------

pub struct ExperienceSearchTool;
#[async_trait]
impl AgentTool for ExperienceSearchTool {
    fn name(&self) -> &str {
        "experience_search"
    }
    fn description(&self) -> &str {
        "Search past task experiences (successes and failures) before tackling similar work."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Memory
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string" },
                "status": { "type": "string" },
                "limit": { "type": "integer" }
            },
            "required": ["query"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
        let st = args
            .get("status")
            .and_then(|v| v.as_str())
            .and_then(ExperienceStatus::parse);
        let lim = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(8) as usize;
        let hits = ctx.store.experience_search(q, None, st, lim)?;
        let out: Vec<Value> = hits
            .into_iter()
            .map(|(rec, score)| json!({ "score": score, "experience": rec }))
            .collect();
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&out)?))
    }
}

pub struct ExperienceRecordTool;
#[async_trait]
impl AgentTool for ExperienceRecordTool {
    fn name(&self) -> &str {
        "experience_record"
    }
    fn description(&self) -> &str {
        "Record a task experience (method, error, root cause, fix, verification) and check for repeated errors."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Memory
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::MemoryWrite
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "task": { "type": "string" },
                "goal": { "type": "string" },
                "applied_method": { "type": "string" },
                "error": { "type": "string" },
                "root_cause": { "type": "string" },
                "fix": { "type": "string" },
                "verification": { "type": "string" },
                "result": { "type": "string" },
                "status": { "type": "string" }
            },
            "required": ["task", "goal"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let err_txt = args
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let inp = ExperienceInput {
            workspace: ctx.workspace.display().to_string(),
            task: args
                .get("task")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("missing 'task'"))?
                .into(),
            goal: args
                .get("goal")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("missing 'goal'"))?
                .into(),
            initial_state: String::new(),
            constraints: String::new(),
            selected_tools: Vec::new(),
            applied_method: args
                .get("applied_method")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .into(),
            error: err_txt.clone(),
            root_cause: args
                .get("root_cause")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .into(),
            fix: args
                .get("fix")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .into(),
            verification: args
                .get("verification")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .into(),
            result: args
                .get("result")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .into(),
            execution_time_ms: 0,
            token_usage: 0,
            user_feedback: String::new(),
            reusability: 0.6,
            status: args
                .get("status")
                .and_then(|v| v.as_str())
                .and_then(ExperienceStatus::parse)
                .unwrap_or(ExperienceStatus::Proposed),
        };
        let rec = ctx.store.experience_record(inp)?;
        let repeat =
            if !err_txt.is_empty() {
                Some(ctx.store.experience_detect_repeated_error(
                    &ctx.workspace.display().to_string(),
                    &err_txt,
                )?)
            } else {
                None
            };
        Ok(ToolOutput::ok(serde_json::to_string_pretty(
            &json!({ "recorded": rec, "repeat_check": repeat }),
        )?))
    }
}

pub struct ExperienceVerifyTool;
#[async_trait]
impl AgentTool for ExperienceVerifyTool {
    fn name(&self) -> &str {
        "experience_verify"
    }
    fn description(&self) -> &str {
        "Transition an experience's verification lifecycle status."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Memory
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::MemoryWrite
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "id": { "type": "integer" },
                "status": { "type": "string" },
                "verification": { "type": "string" },
                "feedback": { "type": "string" }
            },
            "required": ["id", "status", "verification"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let id = args
            .get("id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| anyhow!("missing 'id'"))?;
        let st = args
            .get("status")
            .and_then(|v| v.as_str())
            .and_then(ExperienceStatus::parse)
            .ok_or_else(|| anyhow!("invalid 'status'"))?;
        let ver = args
            .get("verification")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let fb = args.get("feedback").and_then(|v| v.as_str());
        match ctx.store.experience_verify(id, st, ver, fb)? {
            Some(r) => Ok(ToolOutput::ok(serde_json::to_string_pretty(&r)?)),
            None => Ok(ToolOutput::err(format!("Experience #{id} not found"))),
        }
    }
}

pub struct ExperienceCompareTool;
#[async_trait]
impl AgentTool for ExperienceCompareTool {
    fn name(&self) -> &str {
        "experience_compare"
    }
    fn description(&self) -> &str {
        "Compare two recorded experiences (timing, tokens, error signatures, reusability)."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Memory
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "id_a": { "type": "integer" }, "id_b": { "type": "integer" } },
            "required": ["id_a", "id_b"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let a = args
            .get("id_a")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| anyhow!("missing 'id_a'"))?;
        let b = args
            .get("id_b")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| anyhow!("missing 'id_b'"))?;
        match ctx.store.experience_compare(a, b)? {
            Some(v) => Ok(ToolOutput::ok(serde_json::to_string_pretty(&v)?)),
            None => Ok(ToolOutput::err("One or both experience IDs not found")),
        }
    }
}
