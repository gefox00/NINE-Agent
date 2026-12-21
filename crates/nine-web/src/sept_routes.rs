//! REST routes for Sept Profile, Chunked Resumable Attachments (4G-safe),
//! Knowledge Base v4 (Hybrid RRF + Cascade Delete), Memory Conflicts,
//! Dynamic Skill Manager, and Experience Learning.

use crate::AppState;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as AxPath, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::Utc;
use nine_agent_core::SeptProfile;
use nine_memory::knowledge::{AttachmentRegistryRecord, KnowledgeSearchOptions};
use nine_memory::ExperienceInput;
use nine_protocol::{ExperienceStatus, SkillLifecycleState};
use nine_tools::analyzers::{detect_file_signature, select_analyzer, Sha256};
use nine_tools::file_intel::{sanitize_filename, uploads_dir};
use nine_tools::skills;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use tokio::sync::Mutex;

const MAX_CHUNK_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOTAL_CHUNKED_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone, Debug)]
struct UploadSession {
    filename: String,
    session_id: String,
    mime_type: String,
    total_chunks: usize,
    staging_dir: PathBuf,
    cancelled: bool,
}

fn upload_sessions() -> &'static Mutex<HashMap<String, UploadSession>> {
    static MAP: OnceLock<Mutex<HashMap<String, UploadSession>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn analysis_jobs() -> &'static Mutex<HashMap<String, String>> {
    static MAP: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn attach_sept_routes(router: Router<AppState>) -> Router<AppState> {
    router
        .route("/api/sept", get(api_sept_profile))
        .route("/api/capabilities", get(api_capabilities))
        .route("/api/attachments", get(api_attachments_list))
        .route("/api/attachments/init", post(api_attachment_init))
        .route(
            "/api/attachments/{id}/chunk/{idx}",
            put(api_attachment_chunk).layer(DefaultBodyLimit::max(MAX_CHUNK_BYTES + 4096)),
        )
        .route(
            "/api/attachments/{id}/complete",
            post(api_attachment_complete),
        )
        .route("/api/attachments/{id}/cancel", post(api_attachment_cancel))
        .route(
            "/api/attachments/{id}",
            get(api_attachment_status).delete(api_attachment_delete),
        )
        .route("/api/knowledge", get(api_knowledge_query))
        .route(
            "/api/knowledge/{id}",
            get(api_knowledge_detail).delete(api_knowledge_delete),
        )
        .route("/api/knowledge/{id}/reindex", post(api_knowledge_reindex))
        .route("/api/memory/conflicts", get(api_memory_conflicts))
        .route("/api/memory/{id}/update", post(api_memory_update))
        .route("/api/skills", get(api_skills_list).post(api_skills_create))
        .route("/api/skills/{id}", get(api_skills_detail))
        .route("/api/skills/{id}/validate", post(api_skills_validate))
        .route("/api/skills/{id}/activate", post(api_skills_activate))
        .route("/api/skills/{id}/deprecate", post(api_skills_deprecate))
        .route("/api/skills/{id}/rollback", post(api_skills_rollback))
        .route(
            "/api/experiences",
            get(api_experiences_list).post(api_experiences_record),
        )
        .route("/api/experiences/{id}/verify", post(api_experiences_verify))
}

async fn api_sept_profile(State(st): State<AppState>) -> Json<Value> {
    let prof = SeptProfile::load_or_init(&st.runtime.config.workspace);
    Json(json!({
        "display_name": prof.preferences.display_name,
        "japanese_name": prof.preferences.japanese_name,
        "agent_id": prof.preferences.agent_id,
        "role": prof.preferences.role,
        "preferences": prof.preferences,
        "profile_dir": prof.profile_dir.display().to_string(),
        "approval_policy_immutable": true,
    }))
}

async fn api_capabilities(State(st): State<AppState>) -> Json<Value> {
    let aux = st
        .runtime
        .tool_ctx
        .llm_client
        .fetch_core_capabilities()
        .await;
    Json(json!({
        "core": aux,
        "blender_available": nine_tools::analyzers::discover_blender_exe().is_some(),
        "tool_count": st.runtime.registry.names().len(),
    }))
}

#[derive(Deserialize)]
struct InitUploadReq {
    filename: String,
    #[serde(default)]
    total_size: u64,
    total_chunks: usize,
    #[serde(default)]
    mime_type: String,
    #[serde(default)]
    session_id: String,
}

async fn api_attachment_init(
    State(st): State<AppState>,
    Json(req): Json<InitUploadReq>,
) -> (StatusCode, Json<Value>) {
    if req.total_chunks == 0 || req.total_chunks > 256 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "total_chunks must be between 1 and 256" })),
        );
    }
    if req.total_size > MAX_TOTAL_CHUNKED_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "total_size exceeds 128 MiB limit" })),
        );
    }
    let id = format!("att_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let safe_name = sanitize_filename(&req.filename);
    let staging_dir = st
        .runtime
        .config
        .workspace
        .join(".nine-agent")
        .join("upload_staging")
        .join(&id);
    if let Err(e) = std::fs::create_dir_all(&staging_dir) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        );
    }
    upload_sessions().lock().await.insert(
        id.clone(),
        UploadSession {
            filename: safe_name.clone(),
            session_id: req.session_id,
            mime_type: req.mime_type,
            total_chunks: req.total_chunks,
            staging_dir,
            cancelled: false,
        },
    );
    (
        StatusCode::OK,
        Json(json!({
            "attachment_id": id,
            "filename": safe_name,
            "chunk_size_bytes": MAX_CHUNK_BYTES,
            "total_chunks": req.total_chunks,
        })),
    )
}

async fn api_attachment_chunk(
    AxPath((id, idx)): AxPath<(String, usize)>,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    if body.len() > MAX_CHUNK_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "chunk exceeds 4 MiB limit" })),
        );
    }
    let sess = {
        let g = upload_sessions().lock().await;
        match g.get(&id).cloned() {
            Some(s) => s,
            None => {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({ "error": "upload session not found" })),
                )
            }
        }
    };
    if sess.cancelled {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": "upload session was cancelled" })),
        );
    }
    if idx >= sess.total_chunks {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "chunk index out of range" })),
        );
    }
    let chunk_path = sess.staging_dir.join(format!("chunk_{idx:04}"));
    if let Err(e) = std::fs::write(&chunk_path, &body) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({ "attachment_id": id, "chunk_index": idx, "bytes": body.len() })),
    )
}

async fn api_attachment_complete(
    State(st): State<AppState>,
    AxPath(id): AxPath<String>,
) -> (StatusCode, Json<Value>) {
    let sess = {
        let mut g = upload_sessions().lock().await;
        match g.remove(&id) {
            Some(s) => s,
            None => {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({ "error": "upload session not found" })),
                )
            }
        }
    };
    if sess.cancelled {
        let _ = std::fs::remove_dir_all(&sess.staging_dir);
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": "upload was cancelled" })),
        );
    }
    let up_dir = uploads_dir(&st.runtime.config.workspace);
    if let Err(e) = std::fs::create_dir_all(&up_dir) {
        let _ = std::fs::remove_dir_all(&sess.staging_dir);
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        );
    }
    let stamp = Utc::now().format("%Y%m%d_%H%M%S_%3f");
    let stored_name = format!("{stamp}_{}", sess.filename);
    let final_path = up_dir.join(&stored_name);

    let mut hasher = Sha256::new();
    let mut header_bytes = Vec::with_capacity(4096);
    let mut total_written: u64 = 0;

    let assemble_res: std::result::Result<(), String> = (|| {
        let mut out_f = std::fs::File::create(&final_path).map_err(|e| e.to_string())?;
        for idx in 0..sess.total_chunks {
            let cp = sess.staging_dir.join(format!("chunk_{idx:04}"));
            let mut in_f = std::fs::File::open(&cp)
                .map_err(|_| format!("Missing chunk {idx}/{}", sess.total_chunks))?;
            let mut buf = [0u8; 65_536];
            loop {
                let n = in_f.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                total_written = total_written.saturating_add(n as u64);
                if total_written > MAX_TOTAL_CHUNKED_BYTES {
                    return Err("Assembled upload exceeded 128 MiB limit".into());
                }
                if header_bytes.len() < 4096 {
                    let take = (4096 - header_bytes.len()).min(n);
                    header_bytes.extend_from_slice(&buf[..take]);
                }
                hasher.update(&buf[..n]);
                out_f.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&sess.staging_dir);
    if let Err(err_msg) = assemble_res {
        let _ = std::fs::remove_file(&final_path);
        return (StatusCode::BAD_REQUEST, Json(json!({ "error": err_msg })));
    }

    let sig = detect_file_signature(&header_bytes);
    if sig.is_executable {
        let _ = std::fs::remove_file(&final_path);
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Executable file signature rejected", "signature": sig.label })),
        );
    }
    let sha = hasher.finalize_hex();
    let ws_str = st.runtime.config.workspace.display().to_string();
    let existing = st
        .runtime
        .tool_ctx
        .store
        .attachment_find_by_sha256(&ws_str, &sha)
        .ok()
        .flatten();
    if let Some(dup) = existing {
        let _ = std::fs::remove_file(&final_path);
        return (
            StatusCode::OK,
            Json(json!({ "deduplicated": true, "attachment": dup })),
        );
    }

    let rec = AttachmentRegistryRecord {
        attachment_id: id.clone(),
        session_id: sess.session_id.clone(),
        workspace: ws_str,
        filename: sess.filename.clone(),
        stored_name: stored_name.clone(),
        sha256: sha,
        mime_type: if sess.mime_type.is_empty() {
            sig.mime_hint.clone()
        } else {
            sess.mime_type.clone()
        },
        detected_signature: sig.label.clone(),
        size_bytes: total_written as i64,
        version: 1,
        status: "analyzing".into(),
        analysis_summary: String::new(),
        created_at: Utc::now().to_rfc3339(),
        expires_at: None,
    };
    if let Err(e) = st.runtime.tool_ctx.store.attachment_registry_upsert(&rec) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        );
    }
    analysis_jobs()
        .lock()
        .await
        .insert(id.clone(), "queued".into());

    // Async background analysis queue (never blocks upload response)
    let store_bg = Arc::new(st.runtime.tool_ctx.store.clone());
    let mut rec_bg = rec.clone();
    let path_bg = final_path.clone();
    let id_bg = id.clone();
    tokio::spawn(async move {
        let summary = tokio::task::spawn_blocking(move || {
            let mut head = Vec::new();
            if let Ok(mut f) = std::fs::File::open(&path_bg) {
                let cap = 2 * 1024 * 1024usize;
                let mut tmp = vec![0u8; cap];
                if let Ok(n) = f.read(&mut tmp) {
                    tmp.truncate(n);
                    head = tmp;
                }
            }
            let fname = path_bg
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file");
            if let Some(an) = select_analyzer(fname, &head) {
                if let Ok(insp) = an.inspect(fname, Some(&path_bg), &head) {
                    if let Ok(ex) = an.extract(fname, Some(&path_bg), &head) {
                        return an.summarize(&insp, &ex);
                    }
                }
            }
            format!("Uploaded ({} bytes)", rec_bg.size_bytes)
        })
        .await
        .unwrap_or_else(|_| "Analysis task failed".into());

        rec_bg.status = "ready".into();
        rec_bg.analysis_summary = summary;
        let _ = store_bg.attachment_registry_upsert(&rec_bg);
        analysis_jobs().lock().await.insert(id_bg, "done".into());
    });

    (
        StatusCode::OK,
        Json(json!({ "deduplicated": false, "attachment": rec })),
    )
}

async fn api_attachment_cancel(AxPath(id): AxPath<String>) -> Json<Value> {
    let mut g = upload_sessions().lock().await;
    if let Some(s) = g.get_mut(&id) {
        s.cancelled = true;
        let _ = std::fs::remove_dir_all(&s.staging_dir);
        return Json(json!({ "cancelled": true, "attachment_id": id }));
    }
    Json(json!({ "cancelled": false, "attachment_id": id }))
}

async fn api_attachment_status(
    State(st): State<AppState>,
    AxPath(id): AxPath<String>,
) -> (StatusCode, Json<Value>) {
    let list = st
        .runtime
        .tool_ctx
        .store
        .attachment_list(None, None, 200)
        .unwrap_or_default();
    if let Some(rec) = list.into_iter().find(|r| r.attachment_id == id) {
        let job = analysis_jobs().lock().await.get(&id).cloned();
        return (
            StatusCode::OK,
            Json(json!({ "attachment": rec, "job_status": job })),
        );
    }
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "attachment not found" })),
    )
}

async fn api_attachment_delete(
    State(st): State<AppState>,
    AxPath(id): AxPath<String>,
) -> Json<Value> {
    let ok = st
        .runtime
        .tool_ctx
        .store
        .attachment_delete(&id)
        .unwrap_or(false);
    Json(json!({ "deleted": ok, "attachment_id": id }))
}

#[derive(Deserialize)]
struct AttListQuery {
    session_id: Option<String>,
}

async fn api_attachments_list(
    State(st): State<AppState>,
    Query(q): Query<AttListQuery>,
) -> Json<Value> {
    let items = st
        .runtime
        .tool_ctx
        .store
        .attachment_list(q.session_id.as_deref(), None, 100)
        .unwrap_or_default();
    Json(json!({ "attachments": items }))
}

#[derive(Deserialize)]
struct KbQuery {
    q: Option<String>,
    collection: Option<String>,
    top_k: Option<usize>,
}

async fn api_knowledge_query(State(st): State<AppState>, Query(q): Query<KbQuery>) -> Json<Value> {
    let stats = st
        .runtime
        .tool_ctx
        .store
        .knowledge_v4_stats()
        .unwrap_or(json!({}));
    let docs = st
        .runtime
        .tool_ctx
        .store
        .rag_list_documents(q.collection.as_deref(), 100)
        .unwrap_or_default();
    let hits = if let Some(query) = q.q.as_deref().filter(|s| !s.trim().is_empty()) {
        let q_emb = st
            .runtime
            .tool_ctx
            .llm_client
            .embed_texts(&[query.to_string()])
            .await
            .ok();
        let opts = KnowledgeSearchOptions {
            query: query.to_string(),
            collection: q.collection.clone(),
            workspace: Some(st.runtime.config.workspace.display().to_string()),
            top_k: q.top_k.unwrap_or(8).clamp(1, 30),
            use_rrf: true,
            query_embedding: q_emb.as_ref().and_then(|r| r.embeddings.first().cloned()),
            query_embedding_model: q_emb.map(|r| r.model),
            ..Default::default()
        };
        st.runtime
            .tool_ctx
            .store
            .knowledge_search(&opts)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    Json(json!({ "stats": stats, "documents": docs, "citations": hits }))
}

async fn api_knowledge_detail(
    State(st): State<AppState>,
    AxPath(id): AxPath<i64>,
) -> (StatusCode, Json<Value>) {
    match st.runtime.tool_ctx.store.knowledge_fetch(id) {
        Ok(Some(d)) => (StatusCode::OK, Json(json!(d))),
        Ok(None) => (StatusCode::NOT_FOUND, Json(json!({ "error": "not found" }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        ),
    }
}

async fn api_knowledge_delete(State(st): State<AppState>, AxPath(id): AxPath<i64>) -> Json<Value> {
    match st.runtime.tool_ctx.store.knowledge_delete_cascade(id) {
        Ok(rep) => Json(json!(rep)),
        Err(e) => Json(json!({ "deleted": false, "error": e.to_string() })),
    }
}

async fn api_knowledge_reindex(
    State(st): State<AppState>,
    AxPath(id): AxPath<i64>,
) -> (StatusCode, Json<Value>) {
    let model = "sentence-transformers/all-MiniLM-L6-v2";
    let missing = match st
        .runtime
        .tool_ctx
        .store
        .knowledge_chunks_missing_embedding(Some(id), model, 64)
    {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            )
        }
    };
    if missing.is_empty() {
        return (StatusCode::OK, Json(json!({ "indexed": 0 })));
    }
    let texts: Vec<String> = missing.iter().map(|(_, t)| t.clone()).collect();
    match st.runtime.tool_ctx.llm_client.embed_texts(&texts).await {
        Ok(emb) => {
            let pairs: Vec<(i64, Vec<f32>)> = missing
                .into_iter()
                .zip(emb.embeddings)
                .map(|((cid, _), v)| (cid, v))
                .collect();
            let stored = st
                .runtime
                .tool_ctx
                .store
                .knowledge_store_external_embeddings(&emb.model, &pairs)
                .unwrap_or(0);
            (
                StatusCode::OK,
                Json(json!({ "indexed": stored, "backend": emb.backend, "device": emb.device })),
            )
        }
        Err(e) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": e.to_string() })),
        ),
    }
}

async fn api_memory_conflicts(State(st): State<AppState>) -> Json<Value> {
    let conflicts = st
        .runtime
        .tool_ctx
        .store
        .memory_conflicts(None)
        .unwrap_or_default();
    Json(json!({ "conflicts": conflicts }))
}

#[derive(Deserialize)]
struct MemUpdateReq {
    title: Option<String>,
    content: Option<String>,
    importance: Option<i32>,
    pinned: Option<bool>,
}

async fn api_memory_update(
    State(st): State<AppState>,
    AxPath(id): AxPath<i64>,
    Json(req): Json<MemUpdateReq>,
) -> (StatusCode, Json<Value>) {
    match st.runtime.tool_ctx.store.memory_update(
        id,
        req.title.as_deref(),
        req.content.as_deref(),
        req.importance,
        req.pinned,
    ) {
        Ok(Some(m)) => (StatusCode::OK, Json(json!({ "memory": m }))),
        Ok(None) => (StatusCode::NOT_FOUND, Json(json!({ "error": "not found" }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        ),
    }
}

async fn api_skills_list(State(st): State<AppState>) -> Json<Value> {
    Json(json!({ "skills": skills::list_skills(&st.runtime.config.workspace) }))
}

async fn api_skills_detail(
    State(st): State<AppState>,
    AxPath(id): AxPath<String>,
) -> (StatusCode, Json<Value>) {
    match skills::read_skill_payload(&st.runtime.config.workspace, &id) {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err(e) => (StatusCode::NOT_FOUND, Json(json!({ "error": e }))),
    }
}

#[derive(Deserialize)]
struct CreateSkillReq {
    id: String,
    #[serde(default)]
    name: String,
    description: String,
    skill_md: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    triggers: Vec<String>,
}

async fn api_skills_create(
    State(st): State<AppState>,
    Json(req): Json<CreateSkillReq>,
) -> (StatusCode, Json<Value>) {
    match skills::create_skill_scaffold(
        &st.runtime.config.workspace,
        skills::SkillCreateInput {
            id_raw: &req.id,
            name: &req.name,
            description: &req.description,
            skill_md: &req.skill_md,
            tags: req.tags,
            triggers: req.triggers,
            source: "web_ui",
        },
    ) {
        Ok(m) => (StatusCode::OK, Json(json!({ "skill": m }))),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))),
    }
}

async fn api_skills_validate(
    State(st): State<AppState>,
    AxPath(id): AxPath<String>,
) -> Json<Value> {
    match skills::validate_skill(&st.runtime.config.workspace, &id) {
        Ok(r) => Json(json!(r)),
        Err(e) => Json(json!({ "valid": false, "error": e })),
    }
}

async fn api_skills_activate(
    State(st): State<AppState>,
    AxPath(id): AxPath<String>,
) -> (StatusCode, Json<Value>) {
    match skills::validate_skill(&st.runtime.config.workspace, &id) {
        Ok(rep) if !rep.valid => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Skill failed validation", "validation": rep })),
            );
        }
        Err(e) => return (StatusCode::NOT_FOUND, Json(json!({ "error": e }))),
        _ => {}
    }
    match skills::set_skill_lifecycle(
        &st.runtime.config.workspace,
        &id,
        SkillLifecycleState::Active,
    ) {
        Ok(m) => (StatusCode::OK, Json(json!({ "skill": m }))),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))),
    }
}

async fn api_skills_deprecate(
    State(st): State<AppState>,
    AxPath(id): AxPath<String>,
) -> (StatusCode, Json<Value>) {
    match skills::set_skill_lifecycle(
        &st.runtime.config.workspace,
        &id,
        SkillLifecycleState::Deprecated,
    ) {
        Ok(m) => (StatusCode::OK, Json(json!({ "skill": m }))),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))),
    }
}

#[derive(Deserialize)]
struct RollbackReq {
    revision: u32,
}

async fn api_skills_rollback(
    State(st): State<AppState>,
    AxPath(id): AxPath<String>,
    Json(req): Json<RollbackReq>,
) -> (StatusCode, Json<Value>) {
    match skills::rollback_skill(&st.runtime.config.workspace, &id, req.revision) {
        Ok(m) => (StatusCode::OK, Json(json!({ "skill": m }))),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))),
    }
}

#[derive(Deserialize)]
struct ExpQuery {
    q: Option<String>,
}

async fn api_experiences_list(
    State(st): State<AppState>,
    Query(q): Query<ExpQuery>,
) -> Json<Value> {
    let query = q.q.unwrap_or_default();
    let hits = st
        .runtime
        .tool_ctx
        .store
        .experience_search(&query, None, None, 50)
        .unwrap_or_default();
    let items: Vec<Value> = hits
        .into_iter()
        .map(|(rec, sc)| json!({ "score": sc, "experience": rec }))
        .collect();
    Json(json!({ "experiences": items }))
}

async fn api_experiences_record(
    State(st): State<AppState>,
    Json(mut req): Json<ExperienceInput>,
) -> (StatusCode, Json<Value>) {
    if req.workspace.trim().is_empty() {
        req.workspace = st.runtime.config.workspace.display().to_string();
    }
    match st.runtime.tool_ctx.store.experience_record(req) {
        Ok(r) => (StatusCode::OK, Json(json!({ "experience": r }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        ),
    }
}

#[derive(Deserialize)]
struct VerifyExpReq {
    status: String,
    verification: String,
    feedback: Option<String>,
}

async fn api_experiences_verify(
    State(st): State<AppState>,
    AxPath(id): AxPath<i64>,
    Json(req): Json<VerifyExpReq>,
) -> (StatusCode, Json<Value>) {
    let Some(status) = ExperienceStatus::parse(&req.status) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid status" })),
        );
    };
    match st.runtime.tool_ctx.store.experience_verify(
        id,
        status,
        &req.verification,
        req.feedback.as_deref(),
    ) {
        Ok(Some(r)) => (StatusCode::OK, Json(json!({ "experience": r }))),
        Ok(None) => (StatusCode::NOT_FOUND, Json(json!({ "error": "not found" }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        ),
    }
}
