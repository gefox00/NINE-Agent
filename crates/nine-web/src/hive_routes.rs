//! REST routes for PROJECT SEPT — HIVE collaborative multi-agent runtime.

use crate::AppState;
use axum::extract::{Path as AxPath, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use nine_agent_core::hive::{recommend_hive_mode, HiveExecutionMode, TeamSpec};
use serde::Deserialize;
use serde_json::{json, Value};

pub fn attach_hive_routes(router: Router<AppState>) -> Router<AppState> {
    router
        .route("/api/hive/status", get(api_hive_status))
        .route("/api/hive/mode", post(api_hive_set_mode))
        .route("/api/hive/teams", get(api_hive_teams))
        .route("/api/hive/teams/run", post(api_hive_team_run))
        .route("/api/hive/teams/{id}", get(api_hive_team_detail))
        .route("/api/hive/teams/{id}/pause", post(api_hive_team_pause))
        .route("/api/hive/teams/{id}/resume", post(api_hive_team_resume))
        .route("/api/hive/teams/{id}/cancel", post(api_hive_team_cancel))
        .route("/api/hive/agents/{id}/stop", post(api_hive_agent_stop))
        .route(
            "/api/hive/tasks/{team_id}/{task_id}/retry",
            post(api_hive_task_retry),
        )
}

async fn api_hive_status(State(st): State<AppState>) -> Json<Value> {
    let snap = st.runtime.hive.status_snapshot();
    Json(serde_json::to_value(snap).unwrap_or_else(|_| json!({ "enabled": true })))
}

#[derive(Deserialize)]
struct ModeReq {
    mode: String,
}

async fn api_hive_set_mode(
    State(st): State<AppState>,
    Json(req): Json<ModeReq>,
) -> (StatusCode, Json<Value>) {
    let Some(mode) = HiveExecutionMode::parse(&req.mode) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(
                json!({ "error": "Unknown mode. Use: single | assisted | team | research | review" }),
            ),
        );
    };
    st.runtime.hive.set_mode(mode);
    (StatusCode::OK, Json(json!({ "mode": mode.as_str() })))
}

async fn api_hive_teams(State(st): State<AppState>) -> Json<Value> {
    Json(json!({ "teams": st.runtime.hive.list_teams() }))
}

#[derive(Deserialize)]
struct TeamRunReq {
    goal: String,
    mode: Option<String>,
    #[serde(default)]
    persist_verified_to_memory: bool,
    #[serde(default)]
    sync: bool,
}

async fn api_hive_team_run(
    State(st): State<AppState>,
    Json(req): Json<TeamRunReq>,
) -> (StatusCode, Json<Value>) {
    let goal = req.goal.trim();
    if goal.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "goal must not be empty" })),
        );
    }
    let mode = match req.mode.as_deref() {
        Some(raw) if !raw.trim().is_empty() && raw.trim() != "auto" => {
            match HiveExecutionMode::parse(raw) {
                Some(m) => m,
                None => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": format!("Invalid mode '{raw}'") })),
                    );
                }
            }
        }
        _ => recommend_hive_mode(goal),
    };

    let mut spec = TeamSpec::from_goal(goal, mode);
    spec.persist_verified_to_memory = req.persist_verified_to_memory;
    let team_id = spec.team_id.clone();

    if req.sync {
        return match st.runtime.hive.run_team(spec).await {
            Ok(out) => (
                StatusCode::OK,
                Json(serde_json::to_value(out).unwrap_or_else(|_| json!({ "team_id": team_id }))),
            ),
            Err(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e, "team_id": team_id })),
            ),
        };
    }

    let hive = st.runtime.hive.clone();
    tokio::spawn(async move {
        let _ = hive.run_team(spec).await;
    });
    (
        StatusCode::ACCEPTED,
        Json(json!({ "team_id": team_id, "mode": mode.as_str(), "status": "accepted" })),
    )
}

async fn api_hive_team_detail(
    State(st): State<AppState>,
    AxPath(id): AxPath<String>,
) -> (StatusCode, Json<Value>) {
    match st.runtime.hive.get_team(&id) {
        Some(snap) => (
            StatusCode::OK,
            Json(serde_json::to_value(snap).unwrap_or_else(|_| json!({ "team_id": id }))),
        ),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": format!("Unknown team '{id}'") })),
        ),
    }
}

async fn api_hive_team_pause(
    State(st): State<AppState>,
    AxPath(id): AxPath<String>,
) -> (StatusCode, Json<Value>) {
    match st.runtime.hive.pause_team(&id) {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "team_id": id, "state": "paused" })),
        ),
        Err(e) => (StatusCode::NOT_FOUND, Json(json!({ "error": e }))),
    }
}

async fn api_hive_team_resume(
    State(st): State<AppState>,
    AxPath(id): AxPath<String>,
) -> (StatusCode, Json<Value>) {
    match st.runtime.hive.resume_team(&id) {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "team_id": id, "state": "running" })),
        ),
        Err(e) => (StatusCode::NOT_FOUND, Json(json!({ "error": e }))),
    }
}

async fn api_hive_team_cancel(
    State(st): State<AppState>,
    AxPath(id): AxPath<String>,
) -> (StatusCode, Json<Value>) {
    match st.runtime.hive.cancel_team(&id) {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "team_id": id, "state": "cancelled" })),
        ),
        Err(e) => (StatusCode::NOT_FOUND, Json(json!({ "error": e }))),
    }
}

async fn api_hive_agent_stop(
    State(st): State<AppState>,
    AxPath(id): AxPath<String>,
) -> (StatusCode, Json<Value>) {
    match st.runtime.hive.stop_agent(&id) {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "agent_id": id, "state": "stopping" })),
        ),
        Err(e) => (StatusCode::NOT_FOUND, Json(json!({ "error": e }))),
    }
}

async fn api_hive_task_retry(
    State(st): State<AppState>,
    AxPath((team_id, task_id)): AxPath<(String, String)>,
) -> (StatusCode, Json<Value>) {
    match st.runtime.hive.retry_task(&team_id, &task_id) {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "team_id": team_id, "task_id": task_id, "status": "ready" })),
        ),
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))),
    }
}
