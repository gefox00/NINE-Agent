//! Embedded Axum HTTP + WebSocket Web Coding Agent IDE (`127.0.0.1:9195`)
//! & Dedicated Smartphone Access PWA Server (`0.0.0.0:9196`, `/m`, Token/Cookie Auth + QR).
//!
//! v0.2.0 WebSocket Reliability Guarantees:
//! - Explicit handling of `RecvError::Lagged` (replays from `EventHub` or emits `ResyncRequired`; NEVER silently dies!)
//! - Monotonic event `seq` + client `Resync { last_seq }` replay & deduplication
//! - Coalesced streaming deltas (35ms / 512 bytes) with immediate flush before every critical event
//! - Periodic WebSocket Ping keepalive (20s) + clean task teardown on close
//! - Explicit `session_id` on `Send` & `Cancel` (eliminating global `active_session_id` races)
//! - Strictly read-only `GET /api/sessions/{id}`

pub mod hive_routes;
pub mod sept_routes;

use anyhow::Result;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, Path as AxPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use base64::Engine as _;
use chrono::{Local, Utc};
use futures_util::{SinkExt, StreamExt};
use nine_agent_core::{
    AgentRuntime, ContextEditError, ModeChangeOutcome, ReplayResult, StructuredSummary,
};
use nine_memory::rag::normalize_collection;
use nine_memory::{MemoryCreate, RagDocInput};
use nine_protocol::{
    AgentEvent, ApprovalDecision, ApprovalMode, EventEnvelope, ExecutionMode, FileAttachment,
    PendingApprovalInfo, TurnRequest,
};
use nine_tools::file_intel::{
    analyze_file_bytes, delete_upload, list_uploads, read_upload_bytes, sanitize_filename,
    save_upload_bytes, MAX_UPLOAD_BYTES,
};
use nine_tools::rag_tools::{
    ingest_local_path, ingest_web_urls, LocalIngestOptions, WebIngestOptions,
};
use qrcode::render::{svg, unicode};
use qrcode::QrCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::sync::{broadcast, mpsc, Notify};
use tracing::{debug, warn};

const INDEX_HTML: &str = include_str!("../assets/index.html");
const STYLES_CSS: &str = concat!(
    include_str!("../assets/styles.css"),
    "\n",
    include_str!("../assets/workspace.css")
);
const MARKDOWN_JS: &str = include_str!("../assets/markdown.js");
const APP_JS: &str = concat!(
    include_str!("../assets/app.js"),
    "\n",
    include_str!("../assets/workspace.js")
);
const MOBILE_HTML: &str = include_str!("../assets/mobile.html");
const MOBILE_CSS: &str = include_str!("../assets/mobile.css");
const MOBILE_JS: &str = include_str!("../assets/mobile.js");
const MANIFEST_JSON: &str = include_str!("../assets/manifest.json");
const ICON_SVG: &str = include_str!("../assets/icon.svg");

const AUTH_COOKIE_NAME: &str = "nine_agent_token";
const DELTA_COALESCE_MS: u64 = 35;
const DELTA_COALESCE_MAX_BYTES: usize = 512;
const WS_PING_INTERVAL_SECS: u64 = 20;

#[derive(Clone, Debug, Serialize)]
pub struct MobileAccessInfo {
    pub enabled: bool,
    pub bind_host: String,
    pub port: u16,
    pub lan_ip: String,
    pub token: Option<String>,
    pub mobile_url: String,
    pub qr_svg: String,
}

impl MobileAccessInfo {
    pub fn build(bind_host: &str, port: u16, token: Option<String>) -> Self {
        let lan_ip = if bind_host == "0.0.0.0" || bind_host == "::" {
            detect_lan_ipv4()
        } else {
            bind_host.to_string()
        };
        let mobile_url = match token.as_deref() {
            Some(tok) if !tok.is_empty() => format!("http://{lan_ip}:{port}/m?token={tok}"),
            _ => format!("http://{lan_ip}:{port}/m"),
        };
        let qr_svg = render_qr_svg(&mobile_url);
        Self {
            enabled: true,
            bind_host: bind_host.to_string(),
            port,
            lan_ip,
            token,
            mobile_url,
            qr_svg,
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub runtime: Arc<AgentRuntime>,
    pub web_token: Option<String>,
    pub mobile_default_root: bool,
    pub mobile_info: Option<MobileAccessInfo>,
    pub shutdown: Arc<Notify>,
}

impl AppState {
    pub fn new(runtime: Arc<AgentRuntime>, web_token: Option<String>) -> Self {
        Self {
            runtime,
            web_token,
            mobile_default_root: false,
            mobile_info: None,
            shutdown: Arc::new(Notify::new()),
        }
    }
}

pub fn generate_access_token() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

pub fn detect_lan_ipv4() -> String {
    for probe in ["192.168.0.1:80", "10.0.0.1:80", "8.8.8.8:80"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(probe).is_ok() {
                if let Ok(addr) = sock.local_addr() {
                    let ip = addr.ip();
                    if ip.is_ipv4() && !ip.is_loopback() {
                        return ip.to_string();
                    }
                }
            }
        }
    }
    "127.0.0.1".to_string()
}

pub fn render_qr_svg(content: &str) -> String {
    QrCode::new(content.as_bytes())
        .map(|code| {
            code.render::<svg::Color>()
                .min_dimensions(200, 200)
                .dark_color(svg::Color("#080c14"))
                .light_color(svg::Color("#ffffff"))
                .quiet_zone(true)
                .build()
        })
        .unwrap_or_default()
}

pub fn render_qr_terminal(content: &str) -> String {
    QrCode::new(content.as_bytes())
        .map(|code| {
            code.render::<unicode::Dense1x2>()
                .dark_color(unicode::Dense1x2::Light)
                .light_color(unicode::Dense1x2::Dark)
                .quiet_zone(true)
                .build()
        })
        .unwrap_or_default()
}

fn verify_token(provided: &str, expected: &str) -> bool {
    provided.len() == expected.len()
        && provided.as_bytes().ct_eq(expected.as_bytes()).unwrap_u8() == 1
}

fn extract_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let mut kv = part.trim().splitn(2, '=');
        let k = kv.next()?.trim();
        let v = kv.next()?.trim();
        if k == name {
            return Some(v);
        }
    }
    None
}

fn make_auth_cookie_header(token: &str, max_age_secs: u64) -> Option<HeaderValue> {
    let val = format!(
        "{AUTH_COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age_secs}"
    );
    HeaderValue::from_str(&val).ok()
}

pub fn build_router(runtime: Arc<AgentRuntime>) -> Router {
    build_router_with_state(AppState::new(runtime, None))
}

pub fn build_router_with_state(state: AppState) -> Router {
    state.runtime.set_interactive_approvals_enabled(true);
    let router = Router::new()
        .route("/", get(page_root))
        .route("/desktop", get(page_desktop))
        .route("/m", get(page_mobile))
        .route("/health", get(api_health))
        .route(
            "/styles.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    STYLES_CSS,
                )
            }),
        )
        .route(
            "/markdown.js",
            get(|| async {
                (
                    [(
                        header::CONTENT_TYPE,
                        "application/javascript; charset=utf-8",
                    )],
                    MARKDOWN_JS,
                )
            }),
        )
        .route(
            "/app.js",
            get(|| async {
                (
                    [(
                        header::CONTENT_TYPE,
                        "application/javascript; charset=utf-8",
                    )],
                    APP_JS,
                )
            }),
        )
        .route(
            "/mobile.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    MOBILE_CSS,
                )
            }),
        )
        .route(
            "/mobile.js",
            get(|| async {
                (
                    [(
                        header::CONTENT_TYPE,
                        "application/javascript; charset=utf-8",
                    )],
                    MOBILE_JS,
                )
            }),
        )
        .route(
            "/manifest.json",
            get(|| async {
                (
                    [(
                        header::CONTENT_TYPE,
                        "application/manifest+json; charset=utf-8",
                    )],
                    MANIFEST_JSON,
                )
            }),
        )
        .route(
            "/icon.svg",
            get(|| async { ([(header::CONTENT_TYPE, "image/svg+xml")], ICON_SVG) }),
        )
        .route("/api/auth/login", post(api_auth_login))
        .route("/api/auth/logout", post(api_auth_logout))
        .route("/ws", get(ws_handler))
        .route("/api/state", get(api_state))
        .route("/api/approvals", get(api_approvals_list))
        .route("/api/approvals/{request_id}", post(api_approval_resolve))
        .route(
            "/api/approvals/always/{tool_name}",
            delete(api_approval_revoke_always),
        )
        .route("/api/mobile/info", get(api_mobile_info))
        .route("/api/tools", get(api_tools))
        .route("/api/mode", post(api_set_mode))
        .route("/api/mode/reject", post(api_reject_mode_change))
        .route("/api/mode/execution", post(api_set_exec_mode))
        .route("/api/profile", post(api_switch_profile))
        .route("/api/system/cancel-all", post(api_system_cancel_all))
        .route("/api/system/shutdown", post(api_system_shutdown))
        .route("/api/undo", post(api_undo))
        .route("/api/compact", post(api_compact))
        .route("/api/clear", post(api_clear))
        .route("/api/pc/screenshot", post(api_pc_screenshot))
        .route("/api/pc/windows", get(api_pc_windows))
        .route("/api/git/diff", get(api_git_diff))
        .route("/api/files", get(api_files))
        .route("/api/files/open", post(api_files_open))
        .route("/api/file", get(api_read_file))
        .route(
            "/api/files/upload",
            post(api_file_upload).layer(DefaultBodyLimit::max(36 * 1024 * 1024)),
        )
        .route("/api/files/uploads", get(api_file_uploads_list))
        .route("/api/files/uploads/{name}", delete(api_file_upload_delete))
        .route(
            "/api/files/analyze",
            post(api_file_analyze).layer(DefaultBodyLimit::max(36 * 1024 * 1024)),
        )
        .route(
            "/api/files/learn",
            post(api_file_learn).layer(DefaultBodyLimit::max(36 * 1024 * 1024)),
        )
        .route("/api/archive/{archive_id}", get(api_archive_get))
        .route("/api/memory", get(api_memory_list).post(api_memory_create))
        .route("/api/memory/{id}", delete(api_memory_delete))
        .route("/api/memory/{id}/pin", post(api_memory_pin))
        .route("/api/rag", get(api_rag_list))
        .route("/api/rag/export", get(api_rag_export))
        .route("/api/rag/ingest/local", post(api_rag_ingest_local))
        .route("/api/rag/ingest/web", post(api_rag_ingest_web))
        .route("/api/rag/note", post(api_rag_note))
        .route("/api/rag/doc/{id}", delete(api_rag_delete_doc))
        .route(
            "/api/rag/collection/{name}",
            delete(api_rag_delete_collection),
        )
        .route("/api/sessions", get(api_sessions).post(api_session_new))
        .route(
            "/api/sessions/{id}",
            get(api_session_get).delete(api_session_delete),
        )
        .route("/api/sessions/{id}/resume", post(api_session_resume))
        .route("/api/sessions/{id}/switch", post(api_session_switch))
        .route("/api/sessions/{id}/steer", post(api_session_steer))
        .route("/api/sessions/{id}/cancel", post(api_session_cancel))
        .route("/api/sessions/{id}/compact", post(api_session_compact))
        .route("/api/sessions/{id}/events", get(api_session_events))
        .route("/api/sessions/{id}/context", get(api_session_context_get))
        .route(
            "/api/sessions/{id}/context/messages",
            put(api_session_context_messages_replace),
        )
        .route(
            "/api/sessions/{id}/context/messages/{index}",
            put(api_session_context_message_update),
        )
        .route(
            "/api/sessions/{id}/context/summary",
            put(api_session_context_summary_update),
        )
        .route(
            "/api/sessions/{id}/context/resend",
            post(api_session_context_resend),
        )
        .route("/api/artifacts/{filename}", get(api_artifact))
        .route("/api/workspace-media", get(api_workspace_media))
        .route("/api/search/status", get(api_search_status))
        .route("/api/integrations/status", get(api_integrations_status));
    let router = sept_routes::attach_sept_routes(router);
    let router = hive_routes::attach_hive_routes(router);
    router
        .layer(from_fn_with_state(state.clone(), auth_middleware))
        .with_state(state)
}

pub async fn run_web_server(runtime: Arc<AgentRuntime>, host: &str, port: u16) -> Result<()> {
    run_web_server_with_token(runtime, host, port, None).await
}

pub async fn run_web_server_with_token(
    runtime: Arc<AgentRuntime>,
    host: &str,
    port: u16,
    web_token: Option<String>,
) -> Result<()> {
    let mut state = AppState::new(runtime, web_token.clone());
    if host != "127.0.0.1" && host != "localhost" {
        let info = MobileAccessInfo::build(host, port, web_token);
        print_mobile_banner(&info);
        state.mobile_info = Some(info);
    }
    let shutdown = state.shutdown.clone();
    let app = build_router_with_state(state);
    let addr: SocketAddr = format!("{host}:{port}").parse()?;
    println!("[NINE-Agent Web IDE] Listening on http://{addr}");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(async move { shutdown.notified().await })
        .await?;
    Ok(())
}

pub async fn run_mobile_server(
    runtime: Arc<AgentRuntime>,
    host: &str,
    port: u16,
    token: Option<String>,
) -> Result<()> {
    let effective_token = token
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(generate_access_token);
    let info = MobileAccessInfo::build(host, port, Some(effective_token.clone()));
    print_mobile_banner(&info);

    let shutdown = Arc::new(Notify::new());
    let state = AppState {
        runtime,
        web_token: Some(effective_token),
        mobile_default_root: true,
        mobile_info: Some(info),
        shutdown: shutdown.clone(),
    };
    let app = build_router_with_state(state);
    let addr: SocketAddr = format!("{host}:{port}").parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(async move { shutdown.notified().await })
        .await?;
    Ok(())
}

pub async fn run_dual_web_server(
    runtime: Arc<AgentRuntime>,
    host: &str,
    port: u16,
    web_token: Option<String>,
    mobile_host: &str,
    mobile_port: u16,
    mobile_token: Option<String>,
) -> Result<()> {
    let effective_mobile_token = mobile_token
        .or_else(|| web_token.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(generate_access_token);
    let info = MobileAccessInfo::build(
        mobile_host,
        mobile_port,
        Some(effective_mobile_token.clone()),
    );
    print_mobile_banner(&info);

    let shutdown = Arc::new(Notify::new());
    let desktop_state = AppState {
        runtime: runtime.clone(),
        web_token,
        mobile_default_root: false,
        mobile_info: Some(info.clone()),
        shutdown: shutdown.clone(),
    };
    let mobile_state = AppState {
        runtime,
        web_token: Some(effective_mobile_token),
        mobile_default_root: true,
        mobile_info: Some(info),
        shutdown: shutdown.clone(),
    };

    let desktop_addr: SocketAddr = format!("{host}:{port}").parse()?;
    let mobile_addr: SocketAddr = format!("{mobile_host}:{mobile_port}").parse()?;
    println!("[NINE-Agent Web IDE] Desktop listener on http://{desktop_addr}");
    println!("[NINE-Agent Mobile ] Smartphone listener on http://{mobile_addr}");

    let desktop_listener = tokio::net::TcpListener::bind(desktop_addr).await?;
    let mobile_listener = tokio::net::TcpListener::bind(mobile_addr).await?;

    let desktop_app = build_router_with_state(desktop_state);
    let mobile_app = build_router_with_state(mobile_state);

    let sd_desk = shutdown.clone();
    let sd_mob = shutdown;
    tokio::try_join!(
        async {
            axum::serve(desktop_listener, desktop_app)
                .with_graceful_shutdown(async move { sd_desk.notified().await })
                .await
                .map_err(anyhow::Error::from)
        },
        async {
            axum::serve(mobile_listener, mobile_app)
                .with_graceful_shutdown(async move { sd_mob.notified().await })
                .await
                .map_err(anyhow::Error::from)
        }
    )?;
    Ok(())
}

fn print_mobile_banner(info: &MobileAccessInfo) {
    println!("============================================================");
    println!(" [NINE-Agent Smartphone Access Server]");
    println!(" LAN URL : {}", info.mobile_url);
    if let Some(tok) = info.token.as_deref() {
        println!(" Token   : {tok}");
    }
    println!(" QR Code (Scan with smartphone camera on same Wi-Fi):");
    println!("{}", render_qr_terminal(&info.mobile_url));
    println!("============================================================");
}

fn maybe_magic_cookie_redirect(
    state: &AppState,
    q: &HashMap<String, String>,
    clean_dest: &str,
) -> Option<Response> {
    let expected = state.web_token.as_deref()?;
    let provided = q.get("token")?;
    if verify_token(provided, expected) {
        let mut resp = Redirect::temporary(clean_dest).into_response();
        if let Some(cookie) = make_auth_cookie_header(expected, 60 * 60 * 24 * 30) {
            resp.headers_mut().insert(header::SET_COOKIE, cookie);
        }
        return Some(resp);
    }
    None
}

async fn page_root(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if state.mobile_default_root {
        if let Some(resp) = maybe_magic_cookie_redirect(&state, &q, "/m") {
            return resp;
        }
        return Redirect::temporary("/m").into_response();
    }
    if let Some(resp) = maybe_magic_cookie_redirect(&state, &q, "/") {
        return resp;
    }
    Html(INDEX_HTML).into_response()
}

async fn page_desktop(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Some(resp) = maybe_magic_cookie_redirect(&state, &q, "/desktop") {
        return resp;
    }
    Html(INDEX_HTML).into_response()
}

async fn page_mobile(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Some(resp) = maybe_magic_cookie_redirect(&state, &q, "/m") {
        return resp;
    }
    Html(MOBILE_HTML).into_response()
}

async fn api_health(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "auth_required": state.web_token.is_some(),
        "mobile_enabled": state.mobile_info.as_ref().map(|m| m.enabled).unwrap_or(false),
    }))
}

#[derive(Deserialize)]
struct LoginReq {
    token: String,
}

async fn api_auth_login(State(state): State<AppState>, Json(req): Json<LoginReq>) -> Response {
    let Some(expected) = state.web_token.as_deref() else {
        return (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    };
    if verify_token(req.token.trim(), expected) {
        let mut resp = (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
        if let Some(cookie) = make_auth_cookie_header(expected, 60 * 60 * 24 * 30) {
            resp.headers_mut().insert(header::SET_COOKIE, cookie);
        }
        resp
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "error": "invalid token" })),
        )
            .into_response()
    }
}

async fn api_auth_logout() -> Response {
    let mut resp = (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    if let Some(cookie) = make_auth_cookie_header("", 0) {
        resp.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    resp
}

async fn auth_middleware(
    State(state): State<AppState>,
    req: axum::http::Request<axum::body::Body>,
    next: Next,
) -> impl IntoResponse {
    let Some(expected) = state.web_token.as_deref() else {
        return next.run(req).await.into_response();
    };
    let path = req.uri().path();
    if matches!(
        path,
        "/" | "/desktop"
            | "/m"
            | "/health"
            | "/styles.css"
            | "/markdown.js"
            | "/app.js"
            | "/mobile.css"
            | "/mobile.js"
            | "/manifest.json"
            | "/icon.svg"
            | "/api/auth/login"
            | "/api/auth/logout"
    ) {
        return next.run(req).await.into_response();
    }
    let provided = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|s| s.to_string())
        .or_else(|| extract_cookie(req.headers(), AUTH_COOKIE_NAME).map(|s| s.to_string()))
        .or_else(|| {
            req.uri().query().and_then(|q| {
                q.split('&')
                    .find_map(|kv| kv.strip_prefix("token=").map(|v| v.to_string()))
            })
        });
    let ok = provided
        .as_deref()
        .map(|p| verify_token(p, expected))
        .unwrap_or(false);
    if ok {
        next.run(req).await.into_response()
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized: valid token or session cookie required" })),
        )
            .into_response()
    }
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    Query(q): Query<HashMap<String, String>>,
    State(state): State<AppState>,
) -> impl IntoResponse {
    let rt = state.runtime;
    let initial_last_seq = q.get("last_seq").and_then(|s| s.parse::<u64>().ok());
    let initial_session = q.get("session_id").cloned();
    ws.on_upgrade(move |socket| handle_ws(socket, rt, initial_last_seq, initial_session))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum ClientWsAction {
    Send {
        text: String,
        #[serde(default)]
        composer: Option<nine_protocol::ComposerOptions>,
        #[serde(default)]
        step_cap: Option<usize>,
        #[serde(default)]
        session_id: Option<String>,
        #[serde(default)]
        client_id: Option<String>,
        #[serde(default)]
        execution_mode: Option<String>,
        #[serde(default)]
        attachments: Vec<FileAttachment>,
    },
    Cancel {
        #[serde(default)]
        session_id: Option<String>,
        #[serde(default)]
        turn_id: Option<String>,
    },
    Approve {
        request_id: String,
        decision: ApprovalDecision,
        #[serde(default)]
        client_id: Option<String>,
    },
    SetMode {
        mode: String,
        #[serde(default)]
        confirm_token: Option<String>,
        #[serde(default)]
        client_id: Option<String>,
    },
    SetExecMode {
        mode: String,
    },
    Resync {
        last_seq: u64,
        #[serde(default)]
        session_id: Option<String>,
    },
}

/// Coalesces rapid `ContentDelta` / `ReasoningDelta` bursts into fewer WS frames while
/// preserving exact sequence ordering and flushing immediately before any critical event.
struct DeltaCoalescer {
    pending: Option<EventEnvelope>,
}

impl DeltaCoalescer {
    fn new() -> Self {
        Self { pending: None }
    }

    fn take(&mut self) -> Option<EventEnvelope> {
        self.pending.take()
    }

    fn is_some(&self) -> bool {
        self.pending.is_some()
    }

    /// Returns an envelope to flush immediately (if any), and optionally buffers `env`.
    fn push(&mut self, env: EventEnvelope) -> Vec<EventEnvelope> {
        let mut to_send = Vec::new();
        if env.critical {
            if let Some(prev) = self.pending.take() {
                to_send.push(prev);
            }
            to_send.push(env);
            return to_send;
        }
        match (&mut self.pending, &env.event) {
            (
                Some(EventEnvelope {
                    seq,
                    timestamp,
                    event:
                        AgentEvent::ContentDelta {
                            session_id: ps,
                            turn_id: pt,
                            delta: pd,
                        },
                    ..
                }),
                AgentEvent::ContentDelta {
                    session_id: ns,
                    turn_id: nt,
                    delta: nd,
                },
            ) if ps == ns && pt == nt => {
                pd.push_str(nd);
                *seq = env.seq;
                *timestamp = env.timestamp;
                if pd.len() >= DELTA_COALESCE_MAX_BYTES {
                    if let Some(full) = self.pending.take() {
                        to_send.push(full);
                    }
                }
            }
            (
                Some(EventEnvelope {
                    seq,
                    timestamp,
                    event:
                        AgentEvent::ReasoningDelta {
                            session_id: ps,
                            turn_id: pt,
                            delta: pd,
                        },
                    ..
                }),
                AgentEvent::ReasoningDelta {
                    session_id: ns,
                    turn_id: nt,
                    delta: nd,
                },
            ) if ps == ns && pt == nt => {
                pd.push_str(nd);
                *seq = env.seq;
                *timestamp = env.timestamp;
                if pd.len() >= DELTA_COALESCE_MAX_BYTES {
                    if let Some(full) = self.pending.take() {
                        to_send.push(full);
                    }
                }
            }
            (_, AgentEvent::ContentDelta { .. } | AgentEvent::ReasoningDelta { .. }) => {
                if let Some(prev) = self.pending.take() {
                    to_send.push(prev);
                }
                self.pending = Some(env);
            }
            _ => {
                if let Some(prev) = self.pending.take() {
                    to_send.push(prev);
                }
                to_send.push(env);
            }
        }
        to_send
    }
}

async fn send_envelope(
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    env: &EventEnvelope,
) -> bool {
    match serde_json::to_string(env) {
        Ok(txt) => sink.send(Message::Text(txt.into())).await.is_ok(),
        Err(e) => {
            warn!(error = %e, "failed to serialize WS event envelope");
            true
        }
    }
}

async fn handle_ws(
    socket: WebSocket,
    rt: Arc<AgentRuntime>,
    initial_last_seq: Option<u64>,
    initial_session: Option<String>,
) {
    let (mut sink, mut stream) = socket.split();
    let mut rx = rt.subscribe();
    let (direct_tx, mut direct_rx) = mpsc::channel::<EventEnvelope>(128);

    // Optional immediate replay if client reconnected with `?last_seq=N`
    if let Some(since) = initial_last_seq {
        queue_resync_envelopes(&rt, since, initial_session.as_deref(), &direct_tx).await;
    }

    let rt_send = rt.clone();
    let send_task = tokio::spawn(async move {
        let mut coalescer = DeltaCoalescer::new();
        let mut last_sent_seq = initial_last_seq.unwrap_or_else(|| rt_send.latest_event_seq());
        let mut flush_tick = tokio::time::interval(Duration::from_millis(DELTA_COALESCE_MS));
        flush_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut ping_tick = tokio::time::interval(Duration::from_secs(WS_PING_INTERVAL_SECS));
        ping_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Consume immediate first ping tick
        ping_tick.tick().await;

        loop {
            tokio::select! {
                biased;

                // Direct resync/control messages take priority
                maybe_direct = direct_rx.recv() => {
                    let Some(env) = maybe_direct else { break; };
                    if let Some(prev) = coalescer.take() {
                        if !send_envelope(&mut sink, &prev).await { break; }
                    }
                    if env.seq > last_sent_seq || matches!(env.event, AgentEvent::ResyncRequired { .. }) {
                        if !send_envelope(&mut sink, &env).await { break; }
                        if env.seq > last_sent_seq {
                            last_sent_seq = env.seq;
                        }
                    }
                }

                // Live broadcast channel with explicit Lagged recovery (NEVER dies on Lagged!)
                recv_res = rx.recv() => {
                    match recv_res {
                        Ok(env) => {
                            if env.seq <= last_sent_seq {
                                continue;
                            }
                            for item in coalescer.push(env) {
                                if !send_envelope(&mut sink, &item).await {
                                    return;
                                }
                                last_sent_seq = last_sent_seq.max(item.seq);
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            warn!(skipped, last_sent_seq, "WS subscriber lagged; attempting replay recovery");
                            if let Some(prev) = coalescer.take() {
                                if !send_envelope(&mut sink, &prev).await { break; }
                                last_sent_seq = last_sent_seq.max(prev.seq);
                            }
                            match rt_send.events_since(last_sent_seq, None) {
                                ReplayResult::Events { events, latest_seq } => {
                                    for ev in events {
                                        if ev.seq > last_sent_seq {
                                            if !send_envelope(&mut sink, &ev).await {
                                                return;
                                            }
                                            last_sent_seq = ev.seq;
                                        }
                                    }
                                    last_sent_seq = last_sent_seq.max(latest_seq);
                                }
                                ReplayResult::GapTooLarge { missed_from_seq, latest_seq } => {
                                    let resync = EventEnvelope::wrap(
                                        latest_seq,
                                        AgentEvent::ResyncRequired {
                                            missed_from_seq,
                                            latest_seq,
                                            reason: format!("Client lagged by {skipped} events; reload session snapshot"),
                                        },
                                    );
                                    if !send_envelope(&mut sink, &resync).await {
                                        return;
                                    }
                                    last_sent_seq = latest_seq;
                                }
                            }
                        }
                        Err(broadcast::error::RecvError::Closed) => {
                            debug!("EventHub broadcast closed; closing WS writer");
                            break;
                        }
                    }
                }

                // Flush coalesced streaming text smoothly every 35ms
                _ = flush_tick.tick(), if coalescer.is_some() => {
                    if let Some(prev) = coalescer.take() {
                        if !send_envelope(&mut sink, &prev).await { break; }
                        last_sent_seq = last_sent_seq.max(prev.seq);
                    }
                }

                // Periodic WS Ping heartbeat for mobile Wi-Fi liveness detection
                _ = ping_tick.tick() => {
                    if sink.send(Message::Ping(Vec::new().into())).await.is_err() {
                        debug!("WS ping failed; closing writer");
                        break;
                    }
                }
            }
        }
    });

    while let Some(Ok(msg)) = stream.next().await {
        match msg {
            Message::Text(txt) => match serde_json::from_str::<ClientWsAction>(&txt) {
                Ok(ClientWsAction::Send {
                    text,
                    composer,
                    step_cap,
                    session_id,
                    client_id,
                    execution_mode,
                    attachments,
                }) => {
                    if composer.is_some()
                        && session_id.as_deref().is_none_or(|s| s.trim().is_empty())
                    {
                        warn!("Dropped composer request without session_id");
                        continue;
                    }
                    let r = rt.clone();
                    tokio::spawn(async move {
                        let target_sid = match session_id.filter(|s| !s.trim().is_empty()) {
                            Some(id) => id,
                            None => r.session_id().await,
                        };
                        let mut req = TurnRequest::new(target_sid.clone(), text);
                        req.client_id = client_id;
                        req.composer = composer;
                        req.max_steps = step_cap.map(|n| n.max(1).min(r.config.max_steps.max(1)));
                        req.execution_mode =
                            execution_mode.as_deref().and_then(ExecutionMode::parse);
                        req.attachments = hydrate_attachments(&r.tool_ctx.workspace, attachments);
                        if let Err(e) = r.run_turn_request(req).await {
                            warn!(session_id = %target_sid, error = %e, "WS turn execution returned error");
                            r.events.emit(AgentEvent::Error {
                                session_id: target_sid,
                                message: e.to_string(),
                            });
                        }
                    });
                }
                Ok(ClientWsAction::Cancel {
                    session_id,
                    turn_id,
                }) => {
                    let target_sid = match session_id.filter(|s| !s.trim().is_empty()) {
                        Some(id) => id,
                        None => rt.session_id().await,
                    };
                    rt.cancel_turn(&target_sid, turn_id.as_deref()).await;
                }
                Ok(ClientWsAction::Approve {
                    request_id,
                    decision,
                    client_id,
                }) => {
                    rt.resolve_approval_with_source(&request_id, decision, client_id.as_deref())
                        .await;
                }
                Ok(ClientWsAction::SetMode {
                    mode,
                    confirm_token,
                    client_id,
                }) => {
                    // M1: same two-step gate as HTTP. Without a confirm
                    // token a relaxation only registers a pending
                    // request (surfaced via Info event + /api/state);
                    // it is never applied silently over WS.
                    let source = format!(
                        "ws:{}",
                        client_id.as_deref().unwrap_or("ws-client")
                    );
                    if let Some(token) = confirm_token.filter(|t| !t.trim().is_empty()) {
                        rt.confirm_approval_mode_change(&token, &source).await;
                    } else if let Some(m) = ApprovalMode::parse(&mode) {
                        rt.request_approval_mode_change(m, &source, None).await;
                    }
                }
                Ok(ClientWsAction::SetExecMode { mode }) => {
                    if let Some(m) = ExecutionMode::parse(&mode) {
                        rt.set_execution_mode(m).await;
                    }
                }
                Ok(ClientWsAction::Resync {
                    last_seq,
                    session_id,
                }) => {
                    queue_resync_envelopes(&rt, last_seq, session_id.as_deref(), &direct_tx).await;
                }
                Err(e) => {
                    debug!(error = %e, "ignoring unrecognized WS client message");
                }
            },
            Message::Close(_) => break,
            _ => {}
        }
    }

    drop(direct_tx);
    send_task.abort();
}

async fn queue_resync_envelopes(
    rt: &AgentRuntime,
    last_seq: u64,
    session_filter: Option<&str>,
    tx: &mpsc::Sender<EventEnvelope>,
) {
    match rt.events_since(last_seq, session_filter) {
        ReplayResult::Events { events, .. } => {
            for ev in events {
                if tx.send(ev).await.is_err() {
                    break;
                }
            }
        }
        ReplayResult::GapTooLarge {
            missed_from_seq,
            latest_seq,
        } => {
            let _ = tx
                .send(EventEnvelope::wrap(
                    latest_seq,
                    AgentEvent::ResyncRequired {
                        missed_from_seq,
                        latest_seq,
                        reason: "Missed events exceed replay window; reload session snapshot"
                            .into(),
                    },
                ))
                .await;
        }
    }
}

// ---------- REST API Handlers ----------

async fn enrich_approvals(rt: &AgentRuntime, items: Vec<PendingApprovalInfo>) -> Vec<Value> {
    let summaries = rt.session_summaries().await;
    let titles: HashMap<String, String> = summaries.into_iter().map(|s| (s.id, s.title)).collect();
    let now = Utc::now();
    items
        .into_iter()
        .map(|item| {
            let session_title = titles
                .get(&item.session_id)
                .cloned()
                .unwrap_or_else(|| item.session_id.clone());
            let remaining_secs = (item.expires_at - now).num_seconds().max(0);
            let ttl_secs = (item.expires_at - item.created_at).num_seconds().max(1);
            json!({
                "request_id": item.request_id,
                "session_id": item.session_id,
                "session_title": session_title,
                "turn_id": item.turn_id,
                "call_id": item.call_id,
                "tool_name": item.tool_name,
                "arguments": item.arguments,
                "risk": item.risk,
                "side_effect": item.side_effect,
                "reason": item.reason,
                "created_at": item.created_at,
                "expires_at": item.expires_at,
                "remaining_secs": remaining_secs,
                "ttl_secs": ttl_secs,
            })
        })
        .collect()
}

async fn api_approvals_list(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let rt = state.runtime;
    let session_filter = q
        .get("session_id")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let pending = rt.pending_approvals_for(session_filter).await;
    let enriched = enrich_approvals(&rt, pending).await;
    let always = rt.always_approved_tools().await;
    Json(json!({
        "ok": true,
        "approval_mode": rt.approval_mode().await.as_str(),
        "server_time": Utc::now(),
        "count": enriched.len(),
        "approvals": enriched,
        "always_approved_tools": always,
    }))
}

#[derive(Deserialize)]
struct ResolveApprovalReq {
    decision: ApprovalDecision,
    #[serde(default)]
    client_id: Option<String>,
}

async fn api_approval_resolve(
    State(state): State<AppState>,
    AxPath(request_id): AxPath<String>,
    Json(req): Json<ResolveApprovalReq>,
) -> impl IntoResponse {
    let rt = state.runtime;
    let source = req
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("http-client");
    match rt
        .resolve_approval_with_source(&request_id, req.decision, Some(source))
        .await
    {
        Some(info) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "request_id": info.request_id,
                "session_id": info.session_id,
                "tool_name": info.tool_name,
                "decision": req.decision,
                "resolved_by": source,
            })),
        ),
        None => (
            StatusCode::CONFLICT,
            Json(json!({
                "ok": false,
                "request_id": request_id,
                "error": "Approval request is no longer pending (already resolved, cancelled, or expired)",
            })),
        ),
    }
}

async fn api_approval_revoke_always(
    State(state): State<AppState>,
    AxPath(tool_name): AxPath<String>,
) -> Json<Value> {
    let rt = state.runtime;
    let removed = rt.revoke_always_approved(&tool_name).await;
    let always = rt.always_approved_tools().await;
    Json(json!({
        "ok": true,
        "removed": removed,
        "always_approved_tools": always,
    }))
}

async fn api_state(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let mobile_enabled = state
        .mobile_info
        .as_ref()
        .map(|m| m.enabled)
        .unwrap_or(false);
    let rt = state.runtime;
    let tel = rt.fetch_telemetry().await;
    let caps = rt.backend_capabilities().await;
    let sid = match q.get("session_id").filter(|s| !s.trim().is_empty()) {
        Some(id) => id.clone(),
        None => rt.session_id().await,
    };
    let (sum, msgs, pending) = match rt.get_session_snapshot(&sid).await {
        Ok(triple) => triple,
        Err(_) => {
            let fallback_id = rt.session_id().await;
            rt.get_session_snapshot(&fallback_id)
                .await
                .unwrap_or_else(|_| {
                    (
                        nine_protocol::SessionSummary {
                            id: fallback_id,
                            title: "New Session".into(),
                            workspace: rt.config.workspace.to_string_lossy().to_string(),
                            message_count: 0,
                            created_at: String::new(),
                            updated_at: String::new(),
                            turn_state: nine_protocol::TurnState::Idle,
                            unsaved: false,
                            summary_version: 0,
                        },
                        Vec::new(),
                        Vec::new(),
                    )
                })
        }
    };
    let mem_cnt = rt.tool_ctx.store.memory_count().unwrap_or(0);
    let rag_stats = rt.tool_ctx.store.rag_stats().ok();
    let budget = rt.budget_report_for(&sum.id).await;
    let all_pending = enrich_approvals(&rt, rt.pending_approvals_for(None).await).await;
    let always_approved = rt.always_approved_tools().await;

    Json(json!({
        "composer_version": 1,
        "active_turn_id": rt.active_turn_id(&sum.id).await,
        "step_limit": rt.config.max_steps,
        "pinned_limit": rt.config.pinned_memory_token_budget,
        "session_id": sum.id,
        "session_title": sum.title,
        "turn_state": sum.turn_state,
        "unsaved": sum.unsaved,
        "summary_version": sum.summary_version,
        "latest_seq": rt.latest_event_seq(),
        "server_time": Utc::now(),
        "sessions": rt.session_summaries().await,
        "workspace": rt.config.workspace.to_string_lossy(),
        "approval_mode": rt.approval_mode().await.as_str(),
        "execution_mode": rt.execution_mode().await.as_str(),
        "estimated_context_tokens": budget.total_used_tokens,
        "budget": budget,
        "memory_count": mem_cnt,
        "rag_document_count": rag_stats.as_ref().map(|s| s.document_count).unwrap_or(0),
        "rag_chunk_count": rag_stats.as_ref().map(|s| s.chunk_count).unwrap_or(0),
        "checkpoints": rt.checkpoints(),
        "pending_approvals": pending,
        "all_pending_approvals": all_pending,
        "always_approved_tools": always_approved,
        "pending_mode_changes": rt.pending_mode_changes().await.iter().map(|r| json!({
            "request_id": r.request_id,
            "from": r.from.as_str(),
            "to": r.to.as_str(),
            "source": r.source,
            "session_id": r.session_id,
            "created_at": r.created_at,
            "expires_at": r.expires_at,
        })).collect::<Vec<_>>(),
        "mode_change_audit": rt.mode_change_audit().await.iter().map(|a| json!({
            "request_id": a.request_id,
            "from": a.from.as_str(),
            "to": a.to.as_str(),
            "source": a.source,
            "session_id": a.session_id,
            "outcome": a.outcome,
            "at": a.at,
        })).collect::<Vec<_>>(),
        "recovered_interrupted": rt.recovered_interrupted,
        "tool_count": rt.registry.names().len(),
        "api_base": rt.config.client.api_base,
        "model": rt.config.client.model,
        "capabilities": caps,
        "mobile_enabled": mobile_enabled,
        "telemetry": tel,
        "messages": msgs,
    }))
}

async fn api_mobile_info(State(state): State<AppState>) -> Json<Value> {
    if let Some(info) = state.mobile_info.as_ref() {
        Json(json!({
            "enabled": info.enabled,
            "bind_host": info.bind_host,
            "port": info.port,
            "lan_ip": info.lan_ip,
            "mobile_url": info.mobile_url,
            "qr_svg": info.qr_svg,
        }))
    } else {
        Json(json!({
            "enabled": false,
            "lan_ip": detect_lan_ipv4(),
        }))
    }
}

async fn api_tools(State(state): State<AppState>) -> Json<Value> {
    let rt = state.runtime;
    Json(json!({ "tools": rt.registry.definitions() }))
}

#[derive(Deserialize)]
struct ModeReq {
    mode: String,
    /// M1: single-use confirmation token (`request_id` from a prior
    /// 409 response). Required to apply a relaxation.
    #[serde(default)]
    confirm_token: Option<String>,
    #[serde(default)]
    client_id: Option<String>,
}

/// M1 two-step approval-mode gate over HTTP.
///
/// - Tightening / no-op: applied immediately, 200.
/// - Relaxation without `confirm_token`: NOT applied, 409 with
///   `confirmation_required: true` and a single-use `request_id`.
/// - Relaxation with `confirm_token`: applied once, 200;
///   unknown/expired/stale tokens get 409 and change nothing.
async fn api_set_mode(
    State(state): State<AppState>,
    Json(req): Json<ModeReq>,
) -> impl IntoResponse {
    let rt = state.runtime;
    let source = format!(
        "http:{}",
        req.client_id.as_deref().unwrap_or("http-client")
    );
    if let Some(token) = req.confirm_token.filter(|t| !t.trim().is_empty()) {
        return match rt.confirm_approval_mode_change(&token, &source).await {
            ModeChangeOutcome::Applied { from, to } => (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "approval_mode": to.as_str(),
                    "from": from.as_str(),
                })),
            ),
            ModeChangeOutcome::Rejected { reason, .. } => (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "approval_mode": rt.approval_mode().await.as_str(),
                    "error": reason,
                })),
            ),
            ModeChangeOutcome::ConfirmationRequired(_) => (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "approval_mode": rt.approval_mode().await.as_str(),
                    "error": "confirmation still required",
                })),
            ),
        };
    }
    if let Some(m) = ApprovalMode::parse(&req.mode) {
        match rt.request_approval_mode_change(m, &source, None).await {
            ModeChangeOutcome::Applied { from, to } => (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "approval_mode": to.as_str(),
                    "from": from.as_str(),
                })),
            ),
            ModeChangeOutcome::ConfirmationRequired(pending) => (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "confirmation_required": true,
                    "request_id": pending.request_id,
                    "from": pending.from.as_str(),
                    "to": pending.to.as_str(),
                    "approval_mode": rt.approval_mode().await.as_str(),
                    "expires_at": pending.expires_at,
                })),
            ),
            ModeChangeOutcome::Rejected { reason, .. } => (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "approval_mode": rt.approval_mode().await.as_str(),
                    "error": reason,
                })),
            ),
        }
    } else {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid mode" })),
        )
    }
}

#[derive(Deserialize)]
struct ModeRejectReq {
    request_id: String,
    #[serde(default)]
    client_id: Option<String>,
}

async fn api_reject_mode_change(
    State(state): State<AppState>,
    Json(req): Json<ModeRejectReq>,
) -> impl IntoResponse {
    let rt = state.runtime;
    let source = format!(
        "http:{}",
        req.client_id.as_deref().unwrap_or("http-client")
    );
    let rejected = rt
        .reject_approval_mode_change(&req.request_id, &source)
        .await;
    (
        if rejected {
            StatusCode::OK
        } else {
            StatusCode::CONFLICT
        },
        Json(json!({
            "ok": rejected,
            "approval_mode": rt.approval_mode().await.as_str(),
        })),
    )
}

async fn api_set_exec_mode(
    State(state): State<AppState>,
    Json(req): Json<ModeReq>,
) -> impl IntoResponse {
    let rt = state.runtime;
    if let Some(m) = ExecutionMode::parse(&req.mode) {
        rt.set_execution_mode(m).await;
        (
            StatusCode::OK,
            Json(json!({ "execution_mode": m.as_str() })),
        )
    } else {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid execution mode" })),
        )
    }
}

#[derive(Deserialize)]
struct ProfileReq {
    profile: String,
    #[serde(default)]
    ctx: Option<u32>,
}
async fn api_switch_profile(
    State(state): State<AppState>,
    Json(req): Json<ProfileReq>,
) -> impl IntoResponse {
    let rt = state.runtime;
    match rt.backend.switch_profile(&req.profile, req.ctx).await {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": e.to_string() })),
        ),
    }
}

async fn api_undo(State(state): State<AppState>) -> Json<Value> {
    let rt = state.runtime;
    match rt.tool_ctx.checkpoints.undo_last() {
        Ok(Some(msg)) => Json(json!({ "ok": true, "message": msg })),
        Ok(None) => Json(json!({ "ok": false, "message": "No checkpoints to undo" })),
        Err(e) => Json(json!({ "ok": false, "message": e.to_string() })),
    }
}

#[derive(Deserialize, Default)]
struct SessionOptReq {
    #[serde(default)]
    session_id: Option<String>,
}

async fn api_compact(
    State(state): State<AppState>,
    body: Option<Json<SessionOptReq>>,
) -> Json<Value> {
    let rt = state.runtime;
    let sid = match body.and_then(|b| b.0.session_id) {
        Some(id) if !id.trim().is_empty() => id,
        _ => rt.session_id().await,
    };
    match rt.compact_session(&sid).await {
        Ok(msg) => Json(json!({ "ok": true, "message": msg })),
        Err(e) => Json(json!({ "ok": false, "message": e.to_string() })),
    }
}

async fn api_clear(State(state): State<AppState>) -> Json<Value> {
    let rt = state.runtime;
    let id = rt.new_session().await;
    Json(json!({ "ok": true, "session_id": id }))
}

async fn api_pc_screenshot(State(state): State<AppState>) -> Json<Value> {
    let rt = state.runtime;
    let Some(tool) = rt.registry.get("pc_screenshot") else {
        return Json(json!({ "ok": false, "error": "pc_screenshot tool unavailable" }));
    };
    let fname = format!("mobile_pc_{}.png", Local::now().format("%H%M%S"));
    match tool
        .execute(json!({ "filename": fname }), &rt.tool_ctx)
        .await
    {
        Ok(out) => {
            let artifact_url = out.artifact_path.as_deref().and_then(|p| {
                std::path::Path::new(p)
                    .file_name()
                    .map(|n| format!("/api/artifacts/{}", n.to_string_lossy()))
            });
            Json(json!({
                "ok": out.ok,
                "content": out.content,
                "artifact_url": artifact_url,
                "timestamp": Local::now().format("%H:%M:%S").to_string(),
            }))
        }
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

async fn api_pc_windows(State(state): State<AppState>) -> Json<Value> {
    let rt = state.runtime;
    let Some(tool) = rt.registry.get("pc_list_windows") else {
        return Json(json!({ "ok": false, "error": "pc_list_windows tool unavailable" }));
    };
    match tool.execute(json!({}), &rt.tool_ctx).await {
        Ok(out) => Json(json!({ "ok": out.ok, "content": out.content })),
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

async fn api_git_diff(State(state): State<AppState>) -> Json<Value> {
    let rt = state.runtime;
    let Some(tool) = rt.registry.get("git_diff") else {
        return Json(json!({ "ok": false, "error": "git_diff tool unavailable" }));
    };
    match tool.execute(json!({}), &rt.tool_ctx).await {
        Ok(out) => Json(json!({ "ok": out.ok, "content": out.content })),
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

async fn api_files(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let rt = state.runtime;
    let rel = q.get("path").map(|s| s.as_str()).unwrap_or(".");
    let dir = match rt.tool_ctx.resolve_path(rel, false) {
        Ok(d) => d,
        Err(e) => return Json(json!({ "error": e.to_string(), "entries": [] })),
    };
    let mut entries = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name == ".git" || name == "target" || name == "node_modules" {
                continue;
            }
            let is_dir = ent.file_type().map(|t| t.is_dir()).unwrap_or(false);
            let p = ent.path();
            let rel_path = p
                .strip_prefix(&rt.config.workspace)
                .unwrap_or(&p)
                .to_string_lossy()
                .to_string();
            entries.push(json!({ "name": name, "path": rel_path, "is_dir": is_dir }));
        }
    }
    entries.sort_by(|a, b| {
        let da = a["is_dir"].as_bool().unwrap_or(false);
        let db = b["is_dir"].as_bool().unwrap_or(false);
        db.cmp(&da)
            .then_with(|| a["name"].as_str().cmp(&b["name"].as_str()))
    });
    Json(json!({ "dir": rel, "entries": entries }))
}

async fn api_files_open(
    State(state): State<AppState>,
    Json(req): Json<HashMap<String, String>>,
) -> Json<Value> {
    let raw = req.get("path").map(|s| s.as_str()).unwrap_or("");
    if raw.trim().is_empty() {
        return Json(json!({ "ok": false, "error": "path is required" }));
    }
    let path = match state.runtime.tool_ctx.resolve_path(raw, true) {
        Ok(p) => p,
        Err(e) => return Json(json!({ "ok": false, "error": e.to_string() })),
    };
    if !path.exists() {
        return Json(
            json!({ "ok": false, "error": format!("path does not exist: {}", path.display()) }),
        );
    }
    let target = if path.is_dir() {
        path.clone()
    } else {
        path.parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| path.clone())
    };
    let status = std::process::Command::new("explorer.exe")
        .arg(&target)
        .status();
    // explorer.exe launches asynchronously and commonly exits with code 1
    // even on success, so a spawned process counts as success.
    match status {
        Ok(_) => Json(json!({ "ok": true, "path": target.to_string_lossy() })),
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

async fn api_read_file(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let rt = state.runtime;
    let raw = q.get("path").map(|s| s.as_str()).unwrap_or("");
    match rt
        .tool_ctx
        .resolve_path(raw, false)
        .and_then(|p| Ok((p.clone(), std::fs::read_to_string(p)?)))
    {
        Ok((p, content)) => {
            let clipped: String = content.chars().take(60_000).collect();
            Json(json!({ "path": p.to_string_lossy(), "content": clipped }))
        }
        Err(e) => Json(json!({ "error": e.to_string() })),
    }
}

async fn api_archive_get(
    State(state): State<AppState>,
    AxPath(archive_id): AxPath<String>,
) -> impl IntoResponse {
    let rt = state.runtime;
    match rt.tool_ctx.store.get_archived_message(&archive_id) {
        Ok(Some(arch)) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "archive_id": arch.archive_id,
                "session_id": arch.session_id,
                "msg_index": arch.msg_index,
                "message": arch.message,
                "created_at": arch.created_at,
            })),
        ),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "archive entry not found" })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

async fn api_memory_list(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let rt = state.runtime;
    let query = q.get("q").map(|s| s.as_str()).unwrap_or("");
    let res = if query.trim().is_empty() {
        rt.tool_ctx
            .store
            .memory_list(Some(&rt.tool_ctx.memory_scope), 50)
    } else {
        rt.tool_ctx
            .store
            .memory_search(query, Some(&rt.tool_ctx.memory_scope), None, 30)
    };
    match res {
        Ok(memories) => (StatusCode::OK, Json(json!({ "memories": memories }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "memories": [], "error": e.to_string() })),
        ),
    }
}

#[derive(Deserialize)]
struct CreateMemoryReq {
    title: String,
    content: String,
    #[serde(default = "default_cat")]
    category: String,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    pinned: bool,
    #[serde(default = "default_imp")]
    importance: i32,
}
fn default_cat() -> String {
    "fact".into()
}
fn default_imp() -> i32 {
    6
}

async fn api_memory_create(
    State(state): State<AppState>,
    Json(req): Json<CreateMemoryReq>,
) -> impl IntoResponse {
    let rt = state.runtime;
    let scope = req
        .scope
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&rt.tool_ctx.memory_scope);
    let mut create = MemoryCreate::new(scope, &req.category, &req.title, &req.content);
    create.importance = req.importance;
    create.pinned = req.pinned;
    create.source = "ui".into();
    match rt.tool_ctx.store.memory_store(create) {
        Ok(m) => (StatusCode::OK, Json(json!({ "ok": true, "memory": m }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

async fn api_memory_delete(
    State(state): State<AppState>,
    AxPath(id): AxPath<i64>,
) -> impl IntoResponse {
    let rt = state.runtime;
    match rt.tool_ctx.store.memory_delete(id) {
        Ok(ok) => (StatusCode::OK, Json(json!({ "ok": ok }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

#[derive(Deserialize)]
struct PinReq {
    pinned: bool,
}
async fn api_memory_pin(
    State(state): State<AppState>,
    AxPath(id): AxPath<i64>,
    Json(req): Json<PinReq>,
) -> impl IntoResponse {
    let rt = state.runtime;
    match rt.tool_ctx.store.memory_set_pinned(id, req.pinned) {
        Ok(ok) => (StatusCode::OK, Json(json!({ "ok": ok }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

async fn api_rag_list(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let rt = state.runtime;
    let query = q.get("q").map(|s| s.trim()).unwrap_or("");
    let col = q
        .get("collection")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(50)
        .clamp(1, 200);

    let stats = match rt.tool_ctx.store.rag_stats() {
        Ok(s) => s,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": e.to_string() })),
            )
        }
    };
    let docs = rt
        .tool_ctx
        .store
        .rag_list_documents(col, limit)
        .unwrap_or_default();
    let hits = if query.is_empty() {
        Vec::new()
    } else {
        rt.tool_ctx
            .store
            .rag_search(query, col, None, 10)
            .unwrap_or_default()
    };
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "stats": stats,
            "documents": docs,
            "hits": hits,
        })),
    )
}

#[derive(Deserialize)]
struct RagIngestLocalReq {
    path: String,
    #[serde(default)]
    collection: Option<String>,
    #[serde(default)]
    max_files: Option<usize>,
    #[serde(default)]
    tags: Vec<String>,
}

async fn api_rag_ingest_local(
    State(state): State<AppState>,
    Json(req): Json<RagIngestLocalReq>,
) -> impl IntoResponse {
    let rt = state.runtime;
    let mut opts = LocalIngestOptions::default();
    if let Some(c) = req.collection.filter(|s| !s.trim().is_empty()) {
        opts.collection = c;
    }
    if let Some(m) = req.max_files {
        opts.max_files = m;
    }
    opts.tags = req.tags;
    let cancel = tokio_util::sync::CancellationToken::new();
    match ingest_local_path(&rt.tool_ctx, &req.path, opts, &cancel) {
        Ok(report) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "report": report })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

#[derive(Deserialize)]
struct RagIngestWebReq {
    url: String,
    #[serde(default)]
    collection: Option<String>,
    #[serde(default)]
    follow_links: bool,
    #[serde(default)]
    max_pages: Option<usize>,
    #[serde(default)]
    tags: Vec<String>,
}

async fn api_rag_ingest_web(
    State(state): State<AppState>,
    Json(req): Json<RagIngestWebReq>,
) -> impl IntoResponse {
    let rt = state.runtime;
    let mut opts = WebIngestOptions {
        follow_links: req.follow_links,
        tags: req.tags,
        ..WebIngestOptions::default()
    };
    if let Some(c) = req.collection.filter(|s| !s.trim().is_empty()) {
        opts.collection = c;
    }
    if let Some(m) = req.max_pages {
        opts.max_pages = m;
    }
    let cancel = tokio_util::sync::CancellationToken::new();
    match ingest_web_urls(&rt.tool_ctx, &[req.url], opts, cancel).await {
        Ok(report) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "report": report })),
        ),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

#[derive(Deserialize)]
struct RagNoteReq {
    title: String,
    content: String,
    #[serde(default)]
    collection: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
}

async fn api_rag_note(
    State(state): State<AppState>,
    Json(req): Json<RagNoteReq>,
) -> impl IntoResponse {
    let rt = state.runtime;
    let col = normalize_collection(req.collection.as_deref());
    let slug = normalize_collection(Some(&req.title));
    match rt.tool_ctx.store.rag_upsert_document(RagDocInput {
        collection: col,
        source_type: "note".into(),
        source_uri: format!("note://{slug}"),
        title: req.title,
        content: req.content,
        tags: req.tags,
        chunk_size: None,
        chunk_overlap: None,
    }) {
        Ok(out) => (StatusCode::OK, Json(json!({ "ok": true, "outcome": out }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

async fn api_rag_delete_doc(
    State(state): State<AppState>,
    AxPath(id): AxPath<i64>,
) -> impl IntoResponse {
    let rt = state.runtime;
    match rt.tool_ctx.store.rag_delete_document(id) {
        Ok(ok) => (StatusCode::OK, Json(json!({ "ok": ok }))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

async fn api_rag_delete_collection(
    State(state): State<AppState>,
    AxPath(name): AxPath<String>,
) -> impl IntoResponse {
    let rt = state.runtime;
    match rt.tool_ctx.store.rag_delete_collection(&name) {
        Ok(deleted) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "deleted": deleted })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

#[derive(Deserialize)]
struct RagExportQuery {
    #[serde(default)]
    collection: Option<String>,
}

async fn api_rag_export(
    State(state): State<AppState>,
    Query(q): Query<RagExportQuery>,
) -> impl IntoResponse {
    let col = q.collection.as_deref().filter(|s| !s.trim().is_empty());
    match state.runtime.tool_ctx.store.rag_export_sft_jsonl(col) {
        Ok(jsonl) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"nine_agent_rag_sft.jsonl\"",
                ),
            ],
            jsonl,
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

fn decode_base64_payload(raw: &str) -> Result<Vec<u8>, (StatusCode, Json<Value>)> {
    let cleaned = raw
        .trim()
        .strip_prefix("data:")
        .and_then(|s| s.split_once(',').map(|(_, b)| b))
        .unwrap_or(raw.trim());
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(cleaned)
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": format!("Invalid base64 payload: {e}") })),
            )
        })?;
    if bytes.len() > MAX_UPLOAD_BYTES {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(
                json!({ "ok": false, "error": format!("File exceeds {MAX_UPLOAD_BYTES} bytes limit") }),
            ),
        ));
    }
    Ok(bytes)
}

fn hydrate_attachments(
    workspace: &std::path::Path,
    items: Vec<FileAttachment>,
) -> Vec<FileAttachment> {
    items
        .into_iter()
        .take(8)
        .map(|mut att| {
            if let Some(saved) = att.saved_name.as_deref().filter(|s| !s.trim().is_empty()) {
                if att.extracted_text.is_none() || att.image_data_url.is_none() {
                    if let Ok((display, bytes)) = read_upload_bytes(workspace, saved) {
                        let rep = analyze_file_bytes(&display, &bytes, Some(&att.mime_type));
                        att.analysis_summary = Some(rep.summary);
                        if !rep.text_extracted.is_empty() {
                            att.extracted_text = Some(rep.text_extracted);
                        }
                        if rep.image_data_url.is_some() {
                            att.image_data_url = rep.image_data_url;
                        }
                        att.size_bytes = rep.size_bytes;
                        att.kind = rep.kind;
                    }
                }
            }
            att
        })
        .collect()
}

#[derive(Deserialize)]
struct FileUploadBody {
    filename: String,
    content_base64: String,
    #[serde(default)]
    mime_type: Option<String>,
    #[serde(default)]
    learn: bool,
    #[serde(default)]
    collection: Option<String>,
    #[serde(default)]
    pin_memory: bool,
    #[serde(default)]
    tags: Vec<String>,
}

async fn api_file_upload(
    State(state): State<AppState>,
    Json(body): Json<FileUploadBody>,
) -> impl IntoResponse {
    let bytes = match decode_base64_payload(&body.content_base64) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let safe_name = sanitize_filename(&body.filename);
    let stored = match save_upload_bytes(&state.runtime.tool_ctx.workspace, &safe_name, &bytes) {
        Ok(s) => s,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": e.to_string() })),
            );
        }
    };
    let mut report = analyze_file_bytes(&safe_name, &bytes, body.mime_type.as_deref());
    let mut learned = None;
    let mut learned_doc_id = None;
    if body.learn && !report.text_extracted.trim().is_empty() {
        let col = normalize_collection(body.collection.as_deref());
        match state
            .runtime
            .tool_ctx
            .store
            .rag_upsert_document(RagDocInput {
                collection: col,
                source_type: "local_file".to_string(),
                source_uri: format!("upload://{stored}"),
                title: safe_name.clone(),
                content: report.text_extracted.clone(),
                tags: body.tags.clone(),
                chunk_size: None,
                chunk_overlap: None,
            }) {
            Ok(out) => {
                learned_doc_id = Some(out.doc_id);
                learned = Some(out);
            }
            Err(e) => {
                warn!(error = %e, "auto-learn failed for uploaded file");
            }
        }
        if body.pin_memory && learned_doc_id.is_some() {
            let _ = state.runtime.tool_ctx.store.memory_store(MemoryCreate {
                scope: state
                    .runtime
                    .tool_ctx
                    .workspace
                    .to_string_lossy()
                    .to_string(),
                layer: "semantic".to_string(),
                category: "learned_file".to_string(),
                title: format!("学習済み: {safe_name}"),
                content: format!(
                    "{}\n{}",
                    report.summary,
                    report.preview.chars().take(400).collect::<String>()
                ),
                tags: body.tags,
                importance: 6,
                confidence: 0.9,
                source: "upload".to_string(),
                pinned: true,
                expires_at: None,
            });
        }
    }
    let att = FileAttachment {
        id: uuid::Uuid::new_v4().to_string(),
        filename: report.filename.clone(),
        mime_type: report.mime_type.clone(),
        size_bytes: report.size_bytes,
        kind: report.kind.clone(),
        saved_name: Some(stored),
        analysis_summary: Some(report.summary.clone()),
        extracted_text: None, // Hydrated server-side from saved_name to keep WS payloads lean
        image_data_url: report.image_data_url.take(),
        learned_doc_id,
    };
    report.text_extracted.clear();
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "attachment": att,
            "analysis": report,
            "learned": learned,
        })),
    )
}

async fn api_file_uploads_list(State(state): State<AppState>) -> Json<Value> {
    let files = list_uploads(&state.runtime.tool_ctx.workspace);
    Json(json!({ "ok": true, "files": files }))
}

async fn api_file_upload_delete(
    State(state): State<AppState>,
    AxPath(name): AxPath<String>,
) -> impl IntoResponse {
    match delete_upload(&state.runtime.tool_ctx.workspace, &name) {
        Ok(deleted) => (StatusCode::OK, Json(json!({ "ok": deleted }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

#[derive(Deserialize)]
struct FileTargetBody {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    upload_name: Option<String>,
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    content_base64: Option<String>,
    #[serde(default)]
    mime_type: Option<String>,
    #[serde(default)]
    collection: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    pin_memory: bool,
}

type HttpJsonErr = (StatusCode, Json<Value>);
type LoadedTargetBytes = (String, Vec<u8>, String);

fn load_target_bytes(
    state: &AppState,
    body: &FileTargetBody,
) -> Result<LoadedTargetBytes, HttpJsonErr> {
    if let Some(b64) = body
        .content_base64
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let bytes = decode_base64_payload(b64)?;
        let fname = sanitize_filename(body.filename.as_deref().unwrap_or("attachment.bin"));
        return Ok((fname.clone(), bytes, format!("inline://{fname}")));
    }
    if let Some(up) = body.upload_name.as_deref().filter(|s| !s.trim().is_empty()) {
        let (disp, bytes) =
            read_upload_bytes(&state.runtime.tool_ctx.workspace, up).map_err(|e| {
                (
                    StatusCode::NOT_FOUND,
                    Json(json!({ "ok": false, "error": e.to_string() })),
                )
            })?;
        return Ok((disp, bytes, format!("upload://{up}")));
    }
    if let Some(rel) = body.path.as_deref().filter(|s| !s.trim().is_empty()) {
        let abs = state
            .runtime
            .tool_ctx
            .resolve_path(rel, false)
            .map_err(|e| {
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": e.to_string() })),
                )
            })?;
        let bytes = std::fs::read(&abs).map_err(|e| {
            (
                StatusCode::NOT_FOUND,
                Json(json!({ "ok": false, "error": e.to_string() })),
            )
        })?;
        if bytes.len() > MAX_UPLOAD_BYTES {
            return Err((
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(
                    json!({ "ok": false, "error": format!("File exceeds {MAX_UPLOAD_BYTES} bytes limit") }),
                ),
            ));
        }
        let disp = abs
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| rel.to_string());
        let uri = abs
            .strip_prefix(&state.runtime.tool_ctx.workspace)
            .unwrap_or(&abs)
            .to_string_lossy()
            .replace('\\', "/");
        return Ok((disp, bytes, format!("file://{uri}")));
    }
    Err((
        StatusCode::BAD_REQUEST,
        Json(json!({ "ok": false, "error": "Provide path, upload_name, or content_base64" })),
    ))
}

async fn api_file_analyze(
    State(state): State<AppState>,
    Json(body): Json<FileTargetBody>,
) -> impl IntoResponse {
    let (fname, bytes, uri) = match load_target_bytes(&state, &body) {
        Ok(t) => t,
        Err(resp) => return resp,
    };
    let mut rep = analyze_file_bytes(&fname, &bytes, body.mime_type.as_deref());
    rep.text_extracted.clear();
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "uri": uri, "analysis": rep })),
    )
}

async fn api_file_learn(
    State(state): State<AppState>,
    Json(body): Json<FileTargetBody>,
) -> impl IntoResponse {
    let (fname, bytes, uri) = match load_target_bytes(&state, &body) {
        Ok(t) => t,
        Err(resp) => return resp,
    };
    let mut rep = analyze_file_bytes(&fname, &bytes, body.mime_type.as_deref());
    let disk_path = nine_tools::file_intel::resolve_contained_disk_path(
        &state.runtime.config.workspace,
        body.path.as_deref(),
        body.upload_name.as_deref(),
    );
    nine_tools::file_intel::enrich_report_with_specialized_analyzer(
        &mut rep,
        disk_path.as_deref(),
        &bytes,
    );
    if rep.text_extracted.trim().is_empty() {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({
                "ok": false,
                "error": format!("No extractable text found in {} ({})", rep.filename, rep.extraction_status),
                "analysis_summary": rep.summary,
                "extraction_note": rep.extraction_note,
            })),
        );
    }
    let col = normalize_collection(body.collection.as_deref());
    let title = body
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&rep.filename)
        .to_string();
    let outcome = match state
        .runtime
        .tool_ctx
        .store
        .rag_upsert_document(RagDocInput {
            collection: col,
            source_type: "local_file".to_string(),
            source_uri: uri,
            title: title.clone(),
            content: rep.text_extracted,
            tags: body.tags.clone(),
            chunk_size: None,
            chunk_overlap: None,
        }) {
        Ok(o) => o,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": e.to_string() })),
            );
        }
    };
    let mut pinned_memory_id = None;
    if body.pin_memory {
        if let Ok(mem) = state.runtime.tool_ctx.store.memory_store(MemoryCreate {
            scope: state
                .runtime
                .tool_ctx
                .workspace
                .to_string_lossy()
                .to_string(),
            layer: "semantic".to_string(),
            category: "learned_file".to_string(),
            title: format!("学習済み: {title}"),
            content: format!(
                "{}\n{}",
                rep.summary,
                rep.preview.chars().take(400).collect::<String>()
            ),
            tags: body.tags,
            importance: 6,
            confidence: 0.9,
            source: "api_file_learn".to_string(),
            pinned: true,
            expires_at: None,
        }) {
            pinned_memory_id = Some(mem.id);
        }
    }
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "learned": outcome,
            "analysis_summary": rep.summary,
            "pinned_memory_id": pinned_memory_id,
            "stats": state.runtime.tool_ctx.store.rag_stats().ok(),
        })),
    )
}

async fn api_system_cancel_all(State(state): State<AppState>) -> Json<Value> {
    let cancelled = state.runtime.cancel_all_turns().await;
    Json(json!({ "ok": true, "cancelled_turns": cancelled }))
}

#[derive(Deserialize, Default)]
struct ShutdownBody {
    /// `"agent_only"` (default) | `"all"` (also calls configured local NINE-Core `/nine/shutdown`)
    #[serde(default)]
    mode: Option<String>,
}

async fn api_system_shutdown(
    State(state): State<AppState>,
    body: Option<Json<ShutdownBody>>,
) -> Json<Value> {
    let mode = body
        .and_then(|Json(b)| b.mode)
        .unwrap_or_else(|| "agent_only".to_string());
    let stop_core = mode.eq_ignore_ascii_case("all");
    let cancelled = state.runtime.cancel_all_turns().await;

    let mut core_shutdown_sent = false;
    if stop_core {
        let base = state
            .runtime
            .config
            .client
            .nine_core_base
            .trim_end_matches('/')
            .to_string();
        if !base.is_empty() {
            let url = format!("{base}/nine/shutdown");
            if let Ok(cli) = reqwest::Client::builder()
                .timeout(Duration::from_secs(3))
                .build()
            {
                if cli
                    .post(&url)
                    .json(&json!({ "kill_engine": true }))
                    .send()
                    .await
                    .is_ok()
                {
                    core_shutdown_sent = true;
                }
            }
        }
    }

    let notify = state.shutdown.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(220)).await;
        notify.notify_waiters();
    });

    Json(json!({
        "ok": true,
        "status": "shutting_down",
        "mode": if stop_core { "all" } else { "agent_only" },
        "cancelled_turns": cancelled,
        "core_shutdown_sent": core_shutdown_sent,
    }))
}

async fn api_sessions(State(state): State<AppState>) -> Json<Value> {
    let rt = state.runtime;
    Json(json!({
        "active": rt.session_id().await,
        "sessions": rt.session_summaries().await,
    }))
}

async fn api_session_new(State(state): State<AppState>) -> Json<Value> {
    let rt = state.runtime;
    let id = rt.new_session().await;
    Json(json!({
        "ok": true,
        "session_id": id,
        "sessions": rt.session_summaries().await,
    }))
}

/// Strictly READ-ONLY session inspection (NEVER mutates `default_session_id` or overwrites in-flight RAM state).
async fn api_session_get(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
) -> impl IntoResponse {
    let rt = state.runtime;
    match rt.get_session_snapshot(&id).await {
        Ok((sum, msgs, pending)) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "session_id": sum.id,
                "title": sum.title,
                "turn_state": sum.turn_state,
                "unsaved": sum.unsaved,
                "summary_version": sum.summary_version,
                "latest_seq": rt.latest_event_seq(),
                "pending_approvals": pending,
                "messages": msgs,
            })),
        ),
        Err(e) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

async fn api_session_switch(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
) -> impl IntoResponse {
    let rt = state.runtime;
    match rt.switch_session(&id).await {
        Ok(()) => match rt.get_session_snapshot(&id).await {
            Ok((sum, msgs, pending)) => (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "session_id": sum.id,
                    "title": sum.title,
                    "turn_state": sum.turn_state,
                    "unsaved": sum.unsaved,
                    "latest_seq": rt.latest_event_seq(),
                    "pending_approvals": pending,
                    "messages": msgs,
                })),
            ),
            Err(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": e.to_string() })),
            ),
        },
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

async fn api_session_delete(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
) -> impl IntoResponse {
    let rt = state.runtime;
    match rt.delete_session(&id).await {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "active": rt.session_id().await,
                "sessions": rt.session_summaries().await,
            })),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

async fn api_session_resume(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
) -> impl IntoResponse {
    let rt = state.runtime;
    match rt.resume_session(&id).await {
        Ok(sum) => {
            let msgs = rt.messages_for(&sum.id).await;
            let pending = rt.pending_approvals_for(Some(&sum.id)).await;
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "session": sum,
                    "latest_seq": rt.latest_event_seq(),
                    "pending_approvals": pending,
                    "messages": msgs,
                })),
            )
        }
        Err(e) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SteeringInput {
    turn_id: String,
    text: String,
}

async fn api_session_steer(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
    Json(input): Json<SteeringInput>,
) -> (StatusCode, Json<Value>) {
    match state.runtime.steer(&id, &input.turn_id, &input.text).await {
        Ok(()) => (
            StatusCode::ACCEPTED,
            Json(json!({"ok":true, "session_id":id, "turn_id":input.turn_id})),
        ),
        Err(e) => (
            StatusCode::CONFLICT,
            Json(json!({"ok":false,"error":e.to_string()})),
        ),
    }
}

async fn api_session_cancel(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
) -> Json<Value> {
    let rt = state.runtime;
    let cancelled = rt.cancel_turn(&id, None).await;
    Json(json!({ "ok": true, "cancelled": cancelled, "session_id": id }))
}

async fn api_session_compact(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
) -> Json<Value> {
    let rt = state.runtime;
    match rt.compact_session(&id).await {
        Ok(msg) => Json(json!({ "ok": true, "message": msg })),
        Err(e) => Json(json!({ "ok": false, "message": e.to_string() })),
    }
}

async fn api_session_events(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let rt = state.runtime;
    let since = q
        .get("since")
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    match rt.events_since(since, Some(&id)) {
        ReplayResult::Events { events, latest_seq } => Json(json!({
            "resync_required": false,
            "latest_seq": latest_seq,
            "events": events,
        })),
        ReplayResult::GapTooLarge {
            missed_from_seq,
            latest_seq,
        } => Json(json!({
            "resync_required": true,
            "missed_from_seq": missed_from_seq,
            "latest_seq": latest_seq,
            "events": [],
        })),
    }
}

fn context_err_response(err: ContextEditError) -> (StatusCode, Json<Value>) {
    let status = match &err {
        ContextEditError::Busy => StatusCode::CONFLICT,
        ContextEditError::NotFound(_) => StatusCode::NOT_FOUND,
        ContextEditError::Invalid(_) => StatusCode::BAD_REQUEST,
        ContextEditError::Persist(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (
        status,
        Json(json!({ "ok": false, "error": err.to_string() })),
    )
}

async fn api_session_context_get(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
) -> impl IntoResponse {
    let rt = state.runtime;
    match rt.get_session_context(&id).await {
        Ok((sum, summary, messages, budget)) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "session_id": sum.id,
                "title": sum.title,
                "turn_state": sum.turn_state,
                "unsaved": sum.unsaved,
                "summary_version": sum.summary_version,
                "latest_seq": rt.latest_event_seq(),
                "budget": budget,
                "summary": summary,
                "messages": messages,
            })),
        ),
        Err(e) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": e.to_string() })),
        ),
    }
}

#[derive(Deserialize)]
struct ContextMessageEditReq {
    content: String,
}

async fn api_session_context_message_update(
    State(state): State<AppState>,
    AxPath((id, index)): AxPath<(String, usize)>,
    Json(req): Json<ContextMessageEditReq>,
) -> impl IntoResponse {
    let rt = state.runtime;
    match rt.update_session_message(&id, index, req.content).await {
        Ok(messages) => {
            let budget = rt.budget_report_for(&id).await;
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "session_id": id,
                    "index": index,
                    "budget": budget,
                    "messages": messages,
                })),
            )
        }
        Err(e) => context_err_response(e),
    }
}

#[derive(Deserialize)]
struct ContextMessagesReplaceReq {
    messages: Vec<nine_protocol::ChatMessage>,
}

async fn api_session_context_messages_replace(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
    Json(req): Json<ContextMessagesReplaceReq>,
) -> impl IntoResponse {
    let rt = state.runtime;
    match rt.replace_session_messages(&id, req.messages).await {
        Ok(messages) => {
            let budget = rt.budget_report_for(&id).await;
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "session_id": id,
                    "budget": budget,
                    "messages": messages,
                })),
            )
        }
        Err(e) => context_err_response(e),
    }
}

#[derive(Deserialize)]
struct ContextSummaryUpdateReq {
    summary: Option<StructuredSummary>,
}

async fn api_session_context_summary_update(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
    Json(req): Json<ContextSummaryUpdateReq>,
) -> impl IntoResponse {
    let rt = state.runtime;
    match rt.update_session_summary(&id, req.summary).await {
        Ok((summary, summary_version)) => {
            let budget = rt.budget_report_for(&id).await;
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "session_id": id,
                    "summary": summary,
                    "summary_version": summary_version,
                    "budget": budget,
                })),
            )
        }
        Err(e) => context_err_response(e),
    }
}

#[derive(Deserialize)]
struct ContextResendReq {
    index: usize,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    execution_mode: Option<String>,
}

async fn api_session_context_resend(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
    Json(req): Json<ContextResendReq>,
) -> impl IntoResponse {
    let rt = state.runtime;
    match rt
        .prepare_resend_from_message(&id, req.index, req.content)
        .await
    {
        Ok((prompt, attachments)) => {
            let r = rt.clone();
            let sid_spawn = id.clone();
            let prompt_spawn = prompt.clone();
            let client_id = req.client_id;
            let exec_mode = req.execution_mode.as_deref().and_then(ExecutionMode::parse);
            tokio::spawn(async move {
                let mut turn_req = TurnRequest::new(sid_spawn.clone(), prompt_spawn);
                turn_req.client_id = client_id;
                turn_req.execution_mode = exec_mode;
                turn_req.attachments = attachments;
                if let Err(e) = r.run_turn_request(turn_req).await {
                    warn!(session_id = %sid_spawn, error = %e, "context resend turn returned error");
                }
            });
            (
                StatusCode::ACCEPTED,
                Json(json!({
                    "ok": true,
                    "session_id": id,
                    "truncated_to_index": req.index,
                    "prompt": prompt,
                })),
            )
        }
        Err(e) => context_err_response(e),
    }
}

async fn api_search_status() -> Json<Value> {
    let snap = nine_tools::web_search::global_search_router().status_snapshot();
    Json(serde_json::to_value(snap).unwrap_or_else(|_| json!({ "providers": [] })))
}

async fn api_integrations_status(State(state): State<AppState>) -> Json<Value> {
    let rt = state.runtime;
    let mcp = rt.tool_ctx.mcp.status_snapshot().await;
    let editors = nine_tools::creative_tools::discover_unity_editors();
    let vcc_count = nine_tools::creative_tools::read_vcc_user_projects().len();
    let caps = rt.tool_ctx.llm_client.fetch_core_capabilities().await;
    let blender_exe =
        nine_tools::blender_tools::find_blender_binary().map(|p| p.display().to_string());
    let skills = nine_tools::skills::list_skills(&rt.config.workspace);
    let active_skills = skills
        .iter()
        .filter(|s| s.lifecycle == nine_protocol::SkillLifecycleState::Active)
        .count();
    let osc_disabled = std::env::var("SEPT_OSC_DISABLED").as_deref() == Ok("1");
    Json(json!({
        "mcp": mcp,
        "unity": {
            "editors": editors,
            "vcc_project_count": vcc_count,
            "vcc_read_only_protected": true,
        },
        "blender": {
            "available": blender_exe.is_some(),
            "path": blender_exe,
        },
        "vision": {
            "vlm_active": caps.vision_active,
            "mmproj_on_disk": caps.vision_mmproj_on_disk,
            "mechanical_eval_available": true,
        },
        "osc": {
            "mode": "loopback_udp_only",
            "default_target": "127.0.0.1:9000",
            "disabled": osc_disabled,
        },
        "skills_total": skills.len(),
        "skills_active": active_skills,
        "tool_count": rt.registry.names().len(),
    }))
}

async fn api_workspace_media(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let rt = state.runtime;
    let raw = q.get("path").map(|s| s.trim()).unwrap_or("");
    if raw.is_empty() || raw.contains('\0') {
        return (StatusCode::BAD_REQUEST, "Missing path").into_response();
    }
    let lower_raw = raw.to_ascii_lowercase();
    if lower_raw.starts_with("http://")
        || lower_raw.starts_with("https://")
        || lower_raw.starts_with("javascript:")
        || lower_raw.starts_with("data:")
        || lower_raw.starts_with("file:")
    {
        return (StatusCode::BAD_REQUEST, "Unsupported path scheme").into_response();
    }
    // Strip leading ./ or /api/artifacts/ prefix if accidentally passed
    let normalized = raw.replace('\\', "/");
    let rel = normalized
        .strip_prefix("./")
        .unwrap_or(&normalized)
        .trim_start_matches('/');
    if rel
        .split('/')
        .any(|seg| seg == ".." || seg.eq_ignore_ascii_case(".git"))
    {
        return (StatusCode::FORBIDDEN, "Invalid path segment").into_response();
    }

    let ws_canon = match std::fs::canonicalize(&rt.config.workspace) {
        Ok(p) => p,
        Err(_) => return (StatusCode::NOT_FOUND, "Workspace unavailable").into_response(),
    };
    let art_canon = std::fs::canonicalize(&rt.config.artifacts_dir).ok();

    let candidate_path = {
        let p_raw = std::path::Path::new(raw);
        if p_raw.is_absolute() {
            Some(p_raw.to_path_buf())
        } else {
            let in_art = rt.config.artifacts_dir.join(rel);
            let in_ws = rt.config.workspace.join(rel);
            if in_art.is_file() {
                Some(in_art)
            } else if in_ws.is_file() {
                Some(in_ws)
            } else {
                None
            }
        }
    };

    let Some(cand) = candidate_path else {
        return (StatusCode::NOT_FOUND, "Media not found").into_response();
    };
    let Ok(target_canon) = std::fs::canonicalize(&cand) else {
        return (StatusCode::NOT_FOUND, "Media not found").into_response();
    };
    let allowed_root = target_canon.starts_with(&ws_canon)
        || art_canon
            .as_ref()
            .map(|a| target_canon.starts_with(a))
            .unwrap_or(false);
    if !allowed_root || !target_canon.is_file() {
        return (StatusCode::FORBIDDEN, "Path outside workspace").into_response();
    }

    let ext = target_canon
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    let content_type = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp4" => "video/mp4",
        _ => return (StatusCode::FORBIDDEN, "Unsupported media type").into_response(),
    };

    let force_download = q
        .get("download")
        .map(|v| v == "1" || v == "true")
        .unwrap_or(false);
    match std::fs::read(&target_canon) {
        Ok(bytes) => {
            let mut resp = (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, content_type),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                    (header::CACHE_CONTROL, "private, max-age=30"),
                ],
                bytes,
            )
                .into_response();
            if force_download {
                let fname = target_canon
                    .file_name()
                    .map(|s| s.to_string_lossy().replace('"', "_"))
                    .unwrap_or_else(|| format!("media.{ext}"));
                if let Ok(val) = HeaderValue::from_str(&format!("attachment; filename=\"{fname}\""))
                {
                    resp.headers_mut().insert(header::CONTENT_DISPOSITION, val);
                }
            }
            resp
        }
        Err(_) => (StatusCode::NOT_FOUND, "Media unreadable").into_response(),
    }
}

async fn api_artifact(
    State(state): State<AppState>,
    AxPath(filename): AxPath<String>,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let rt = state.runtime;
    let safe_name = std::path::Path::new(&filename)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let path = rt.config.artifacts_dir.join(&safe_name);
    let content_type = match std::path::Path::new(&safe_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("mp4") => "video/mp4",
        Some("glb") => "model/gltf-binary",
        Some("gltf") => "model/gltf+json",
        Some("stl") => "model/stl",
        _ => "application/octet-stream",
    };
    let force_download = q
        .get("download")
        .map(|v| v == "1" || v == "true")
        .unwrap_or(false);
    match std::fs::read(&path) {
        Ok(bytes) => {
            let mut resp = (
                StatusCode::OK,
                [(header::CONTENT_TYPE, content_type)],
                bytes,
            )
                .into_response();
            if force_download {
                let sanitized = safe_name.replace('"', "_");
                if let Ok(val) =
                    HeaderValue::from_str(&format!("attachment; filename=\"{sanitized}\""))
                {
                    resp.headers_mut().insert(header::CONTENT_DISPOSITION, val);
                }
            }
            resp
        }
        Err(_) => (StatusCode::NOT_FOUND, "Artifact not found").into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nine_agent_core::AgentConfig;
    use nine_core_client::MockInferenceBackend;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_tungstenite::{connect_async, tungstenite::Message as TungMsg};

    async fn http_req(
        addr: SocketAddr,
        method: &str,
        path: &str,
        extra_headers: &str,
        body: &str,
    ) -> String {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let cl = if body.is_empty() {
            String::new()
        } else {
            format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                body.len()
            )
        };
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{extra_headers}{cl}Connection: close\r\n\r\n{body}"
        );
        s.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.unwrap();
        String::from_utf8_lossy(&buf).to_string()
    }

    async fn http_get(addr: SocketAddr, path: &str) -> String {
        http_req(addr, "GET", path, "", "").await
    }

    async fn http_get_auth(addr: SocketAddr, path: &str, token: Option<&str>) -> String {
        let auth = token
            .map(|t| format!("Authorization: Bearer {t}\r\n"))
            .unwrap_or_default();
        http_req(addr, "GET", path, &auth, "").await
    }

    #[tokio::test]
    async fn test_web_ide_routes_serve_assets_and_api() {
        let tmp =
            std::env::temp_dir().join(format!("nine_web_test_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&tmp).unwrap();
        let cfg = AgentConfig::for_workspace(tmp.clone());
        let rt = AgentRuntime::new(cfg).unwrap();
        let app = build_router(rt);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        assert!(http_get(addr, "/").await.starts_with("HTTP/1.1 200 OK"));
        assert!(http_get(addr, "/m").await.starts_with("HTTP/1.1 200 OK"));
        assert!(http_get(addr, "/mobile.css")
            .await
            .starts_with("HTTP/1.1 200 OK"));
        assert!(http_get(addr, "/mobile.js")
            .await
            .starts_with("HTTP/1.1 200 OK"));
        assert!(http_get(addr, "/manifest.json")
            .await
            .starts_with("HTTP/1.1 200 OK"));
        assert!(http_get(addr, "/health")
            .await
            .starts_with("HTTP/1.1 200 OK"));
        assert!(http_get(addr, "/styles.css")
            .await
            .starts_with("HTTP/1.1 200 OK"));
        let md_js = http_get(addr, "/markdown.js").await;
        assert!(md_js.starts_with("HTTP/1.1 200 OK"));
        assert!(md_js.contains("NineMarkdown"));
        assert!(http_get(addr, "/app.js")
            .await
            .starts_with("HTTP/1.1 200 OK"));

        let tools_resp = http_get(addr, "/api/tools").await;
        assert!(tools_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(
            tools_resp.contains("apply_patch")
                && tools_resp.contains("pc_screenshot")
                && tools_resp.contains("tool_search")
                && tools_resp.contains("context_retrieve")
                && tools_resp.contains("blender_execute")
                && tools_resp.contains("blender_render")
                && tools_resp.contains("rag_research")
                && tools_resp.contains("rag_search")
                && tools_resp.contains("web_search")
        );

        let mem_resp = http_get(addr, "/api/memory").await;
        assert!(mem_resp.starts_with("HTTP/1.1 200 OK"));

        let search_st = http_get(addr, "/api/search/status").await;
        assert!(
            search_st.starts_with("HTTP/1.1 200 OK")
                && search_st.contains("wikimedia_commons")
                && search_st.contains("duckduckgo_html")
        );

        // Verify RAG REST API: add note -> hybrid search -> delete
        let rag_note = http_req(
            addr,
            "POST",
            "/api/rag/note",
            "",
            r#"{"title":"RAG APIテスト","content":"NINE-AgentのハイブリッドRAG検索は日本語バイグラムに対応します。","collection":"test-col"}"#,
        )
        .await;
        assert!(
            rag_note.starts_with("HTTP/1.1 200 OK"),
            "rag_note={rag_note}"
        );
        let rag_q = http_get(addr, "/api/rag?q=%E6%97%A5%E6%9C%AC%E8%AA%9E%E3%83%90%E3%82%A4%E3%82%B0%E3%83%A9%E3%83%A0&collection=test-col").await;
        assert!(
            rag_q.starts_with("HTTP/1.1 200 OK") && rag_q.contains("RAG APIテスト"),
            "rag_q={rag_q}"
        );

        srv.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_mobile_auth_bearer_cookie_magic_link_and_qr() {
        let tmp = std::env::temp_dir().join(format!(
            "nine_web_auth_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let cfg = AgentConfig::for_workspace(tmp.clone());
        let rt = AgentRuntime::new(cfg).unwrap();
        let info = MobileAccessInfo::build("0.0.0.0", 9196, Some("secret-token".into()));
        assert!(info.qr_svg.contains("<svg"));
        assert!(!render_qr_terminal(&info.mobile_url).is_empty());

        let state = AppState {
            runtime: rt,
            web_token: Some("secret-token".into()),
            mobile_default_root: true,
            mobile_info: Some(info),
            shutdown: Arc::new(Notify::new()),
        };
        let app = build_router_with_state(state);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        assert!(http_get(addr, "/").await.starts_with("HTTP/1.1 307"));
        assert!(http_get(addr, "/m").await.starts_with("HTTP/1.1 200 OK"));
        assert!(http_get(addr, "/markdown.js")
            .await
            .starts_with("HTTP/1.1 200 OK"));
        assert!(http_get(addr, "/health")
            .await
            .starts_with("HTTP/1.1 200 OK"));

        let magic = http_get(addr, "/m?token=secret-token").await;
        assert!(magic.starts_with("HTTP/1.1 307"), "magic={magic}");
        assert!(magic.contains("set-cookie: nine_agent_token=secret-token"));

        assert!(http_get(addr, "/api/tools")
            .await
            .starts_with("HTTP/1.1 401"));
        assert!(http_get_auth(addr, "/api/tools", Some("wrong"))
            .await
            .starts_with("HTTP/1.1 401"));
        assert!(http_get_auth(addr, "/api/tools", Some("secret-token"))
            .await
            .starts_with("HTTP/1.1 200 OK"));
        assert!(http_req(
            addr,
            "GET",
            "/api/mobile/info",
            "Cookie: nine_agent_token=secret-token\r\n",
            ""
        )
        .await
        .starts_with("HTTP/1.1 200 OK"));
        assert!(http_get(addr, "/api/tools?token=secret-token")
            .await
            .starts_with("HTTP/1.1 200 OK"));

        let login_ok = http_req(
            addr,
            "POST",
            "/api/auth/login",
            "",
            r#"{"token":"secret-token"}"#,
        )
        .await;
        assert!(login_ok.starts_with("HTTP/1.1 200 OK"));
        assert!(login_ok.contains("set-cookie: nine_agent_token=secret-token"));

        srv.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_p0_websocket_survives_lag_burst_and_replays_on_reconnect() {
        let tmp =
            std::env::temp_dir().join(format!("nine_web_ws_lag_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&tmp).unwrap();
        let cfg = AgentConfig::for_workspace(tmp.clone());
        let rt =
            AgentRuntime::with_backend(cfg, Arc::new(MockInferenceBackend::echo_mode())).unwrap();
        let sid = rt.new_session().await;
        let app = build_router(rt.clone());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let ws_url = format!("ws://{addr}/ws");
        let (mut ws, _) = connect_async(&ws_url).await.unwrap();

        // Trigger a burst > broadcast capacity (1024) while client isn't draining yet -> forces RecvError::Lagged!
        for i in 0..1_350 {
            rt.events.emit(AgentEvent::ContentDelta {
                session_id: sid.clone(),
                turn_id: "burst_1".into(),
                delta: format!("{i} "),
            });
        }
        // Emit a critical completion event AFTER the lag burst
        let final_env = rt.events.emit(AgentEvent::Info {
            session_id: sid.clone(),
            message: "AFTER_LAG_ALIVE".into(),
        });

        // Drain WS and verify the connection SURVIVED lag and delivered either replayed AFTER_LAG_ALIVE or ResyncRequired
        let mut saw_alive_or_resync = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(250), ws.next()).await {
                Ok(Some(Ok(TungMsg::Text(txt)))) => {
                    if txt.contains("AFTER_LAG_ALIVE") || txt.contains("resync_required") {
                        saw_alive_or_resync = true;
                        break;
                    }
                }
                Ok(Some(Ok(TungMsg::Ping(_)))) => continue,
                _ => break,
            }
        }
        assert!(
            saw_alive_or_resync,
            "WebSocket silently died on RecvError::Lagged!"
        );

        // Verify reconnect with `?last_seq=` replays missed critical event cleanly
        let replay_url = format!(
            "ws://{addr}/ws?last_seq={}&session_id={sid}",
            final_env.seq.saturating_sub(1)
        );
        let (mut ws2, _) = connect_async(&replay_url).await.unwrap();
        let msg = tokio::time::timeout(Duration::from_secs(2), ws2.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let txt = msg.into_text().unwrap();
        assert!(
            txt.contains("AFTER_LAG_ALIVE"),
            "reconnect replay missed event: {txt}"
        );

        let _ = ws.close(None).await;
        let _ = ws2.close(None).await;
        srv.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_p0_ws_dual_clients_pc_and_mobile_no_cross_contamination() {
        let tmp = std::env::temp_dir().join(format!(
            "nine_web_dual_ws_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let cfg = AgentConfig::for_workspace(tmp.clone());
        let rt =
            AgentRuntime::with_backend(cfg, Arc::new(MockInferenceBackend::echo_mode())).unwrap();
        let s_pc = rt.new_session().await;
        let s_mob = rt.new_session().await;
        let app = build_router(rt.clone());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let ws_url = format!("ws://{addr}/ws");
        let (mut ws_pc, _) = connect_async(&ws_url).await.unwrap();
        let (mut ws_mob, _) = connect_async(&ws_url).await.unwrap();

        ws_pc
            .send(TungMsg::Text(
                json!({"action":"send","session_id":s_pc,"text":"FROM_PC_ONLY","client_id":"pc"})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        ws_mob
            .send(TungMsg::Text(
                json!({"action":"send","session_id":s_mob,"text":"FROM_PHONE_ONLY","client_id":"mobile"})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();

        tokio::time::sleep(Duration::from_millis(250)).await;

        let pc_msgs = rt.messages_for(&s_pc).await;
        let mob_msgs = rt.messages_for(&s_mob).await;
        assert_eq!(pc_msgs.len(), 2);
        assert_eq!(mob_msgs.len(), 2);
        assert_eq!(pc_msgs[0].content.as_deref(), Some("FROM_PC_ONLY"));
        assert_eq!(mob_msgs[0].content.as_deref(), Some("FROM_PHONE_ONLY"));

        let _ = ws_pc.close(None).await;
        let _ = ws_mob.close(None).await;
        srv.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_mobile_http_approval_cross_session_auth_and_ws_sync() {
        use nine_core_client::MockTurnStep;

        let tmp = std::env::temp_dir().join(format!(
            "nine_web_mob_appr_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let mut cfg = AgentConfig::for_workspace(tmp.clone());
        cfg.approval_mode = ApprovalMode::Suggest;
        cfg.execution_mode = ExecutionMode::AllTools;
        let mock = MockInferenceBackend::new(vec![
            MockTurnStep::tool_call(
                "call_wf_1",
                "write_file",
                r#"{"path":"hello_mobile.txt","content":"approved from phone"}"#,
            ),
            MockTurnStep::text("file written after mobile approval"),
        ]);
        let rt = AgentRuntime::with_backend(cfg, Arc::new(mock)).unwrap();
        let s_pc = rt.new_session().await;
        let s_phone = rt.new_session().await;

        let info = MobileAccessInfo::build("0.0.0.0", 9196, Some("mob-secret".into()));
        let state = AppState {
            runtime: rt.clone(),
            web_token: Some("mob-secret".into()),
            mobile_default_root: true,
            mobile_info: Some(info),
            shutdown: Arc::new(Notify::new()),
        };
        let app = build_router_with_state(state);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // Verify mobile UI assets contain rebuilt approval sheet, global bar, and approval tab
        let m_html = http_get(addr, "/m").await;
        assert!(m_html.contains("mApprovalModal"));
        assert!(m_html.contains("mGlobalApprBar"));
        assert!(m_html.contains("view-approvals"));
        let m_js = http_get(addr, "/mobile.js").await;
        assert!(m_js.contains("/api/approvals"));

        // Connect a desktop WS client to verify instant ApprovalResolved broadcast when phone approves
        let (mut ws_pc, _) = connect_async(format!("ws://{addr}/ws?token=mob-secret"))
            .await
            .unwrap();

        // Start a PC turn that requires approval in s_pc (different from s_phone!)
        let rt_turn = rt.clone();
        let s_pc_c = s_pc.clone();
        let turn_handle = tokio::spawn(async move {
            rt_turn
                .run_turn_request(TurnRequest::new(&s_pc_c, "write hello_mobile.txt"))
                .await
                .unwrap()
        });

        // Wait briefly for ApprovalRequired to be registered
        let mut req_id = None;
        for _ in 0..40 {
            let pending = rt.pending_approvals_for(None).await;
            if let Some(first) = pending.first() {
                req_id = Some(first.request_id.clone());
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let req_id = req_id.expect("expected pending approval to be created");

        // 1. Unauthenticated phone request MUST be rejected with 401
        let unauth = http_get(addr, "/api/approvals").await;
        assert!(unauth.starts_with("HTTP/1.1 401"), "unauth={unauth}");

        // 2. Authenticated phone GET /api/approvals returns PC's pending approval across sessions
        let list_resp = http_get_auth(addr, "/api/approvals", Some("mob-secret")).await;
        assert!(list_resp.starts_with("HTTP/1.1 200 OK"), "list={list_resp}");
        assert!(list_resp.contains(&req_id));
        assert!(list_resp.contains(&s_pc));
        assert!(list_resp.contains("write_file"));
        assert!(list_resp.contains("remaining_secs"));

        // 3. Even when phone queries /api/state?session_id={s_phone}, all_pending_approvals includes s_pc's approval!
        let state_resp = http_get_auth(
            addr,
            &format!("/api/state?session_id={s_phone}"),
            Some("mob-secret"),
        )
        .await;
        assert!(state_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(
            state_resp.contains("all_pending_approvals") && state_resp.contains(&req_id),
            "all_pending_approvals missing cross-session request: {state_resp}"
        );

        // 4. Smartphone resolves approval over HTTP POST /api/approvals/{request_id}
        let resolve_resp = http_req(
            addr,
            "POST",
            &format!("/api/approvals/{req_id}"),
            "Authorization: Bearer mob-secret\r\n",
            r#"{"decision":"approve_always_for_tool","client_id":"mobile-phone01"}"#,
        )
        .await;
        assert!(
            resolve_resp.starts_with("HTTP/1.1 200 OK"),
            "resolve={resolve_resp}"
        );
        assert!(resolve_resp.contains("mobile-phone01"));

        // 5. Duplicate approval tap returns 409 Conflict (idempotent single-use safety)
        let dup_resp = http_req(
            addr,
            "POST",
            &format!("/api/approvals/{req_id}"),
            "Authorization: Bearer mob-secret\r\n",
            r#"{"decision":"approve_once","client_id":"mobile-phone01"}"#,
        )
        .await;
        assert!(dup_resp.starts_with("HTTP/1.1 409"), "dup={dup_resp}");

        // 6. PC turn completes cleanly and desktop WS receives ApprovalResolved with mobile client_id!
        let outcome = tokio::time::timeout(Duration::from_secs(5), turn_handle)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(outcome.state, nine_protocol::TurnState::Completed);
        assert_eq!(
            std::fs::read_to_string(tmp.join("hello_mobile.txt")).unwrap(),
            "approved from phone"
        );

        let mut saw_mobile_resolved = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(200), ws_pc.next()).await {
                Ok(Some(Ok(TungMsg::Text(txt)))) => {
                    if txt.contains("approval_resolved")
                        && txt.contains(&req_id)
                        && txt.contains("mobile-phone01")
                    {
                        saw_mobile_resolved = true;
                        break;
                    }
                }
                Ok(Some(Ok(TungMsg::Ping(_)))) => continue,
                _ => break,
            }
        }
        assert!(
            saw_mobile_resolved,
            "Desktop WS did not receive ApprovalResolved broadcast from mobile!"
        );

        // 7. Verify always_approved_tools contains write_file and DELETE revokes it cleanly
        let after_list = http_get_auth(addr, "/api/approvals", Some("mob-secret")).await;
        assert!(after_list.contains("\"write_file\""));
        let revoke_resp = http_req(
            addr,
            "DELETE",
            "/api/approvals/always/write_file",
            "Authorization: Bearer mob-secret\r\n",
            "",
        )
        .await;
        assert!(revoke_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(revoke_resp.contains("\"removed\":true"));
        assert!(!revoke_resp.contains("\"write_file\""));

        let _ = ws_pc.close(None).await;
        srv.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_file_upload_analyze_learn_and_rag_export_api() {
        let tmp = std::env::temp_dir().join(format!(
            "nine_web_upload_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let cfg = AgentConfig::for_workspace(tmp.clone());
        let rt = AgentRuntime::new(cfg).unwrap();
        let app = build_router(rt);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // Malformed base64 -> 400
        let bad = http_req(
            addr,
            "POST",
            "/api/files/upload",
            "",
            r#"{"filename":"x.txt","content_base64":"!!!not-base64!!!"}"#,
        )
        .await;
        assert!(bad.starts_with("HTTP/1.1 400"));

        // Valid Japanese markdown upload with learn=true
        let b64 = base64::engine::general_purpose::STANDARD
            .encode("日本語ドキュメント: Q4_G256 は M=1 で有効です。".as_bytes());
        let payload = serde_json::json!({
            "filename": "../../spec.md",
            "content_base64": b64,
            "learn": true,
            "collection": "files-test"
        })
        .to_string();
        let up = http_req(addr, "POST", "/api/files/upload", "", &payload).await;
        assert!(up.starts_with("HTTP/1.1 200 OK"), "unexpected: {up}");
        assert!(up.contains("\"filename\":\"spec.md\""));
        assert!(up.contains("\"status\":\"created\""));

        let body_json: Value = serde_json::from_str(up.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        let saved_name = body_json["attachment"]["saved_name"]
            .as_str()
            .unwrap()
            .to_string();

        // Analyze uploaded file
        let ana = http_req(
            addr,
            "POST",
            "/api/files/analyze",
            "",
            &serde_json::json!({ "upload_name": saved_name }).to_string(),
        )
        .await;
        assert!(ana.starts_with("HTTP/1.1 200 OK"));
        assert!(ana.contains("spec.md"));

        // List uploads & export SFT JSONL
        let list_r = http_get(addr, "/api/files/uploads").await;
        assert!(list_r.starts_with("HTTP/1.1 200 OK") && list_r.contains("spec.md"));

        let exp = http_get(addr, "/api/rag/export?collection=files-test").await;
        assert!(exp.starts_with("HTTP/1.1 200 OK") && exp.contains("Q4_G256"));

        // Delete uploaded file
        let del = http_req(
            addr,
            "DELETE",
            &format!("/api/files/uploads/{saved_name}"),
            "",
            "",
        )
        .await;
        assert!(del.starts_with("HTTP/1.1 200 OK") && del.contains("\"ok\":true"));

        srv.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_system_kill_switch_requires_auth_and_triggers_shutdown() {
        let tmp = std::env::temp_dir().join(format!(
            "nine_web_kill_test_{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let cfg = AgentConfig::for_workspace(tmp.clone());
        let rt = AgentRuntime::new(cfg).unwrap();
        let state = AppState::new(rt, Some("kill-tok".to_string()));
        let shutdown = state.shutdown.clone();
        let app = build_router_with_state(state);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let unauth = http_req(addr, "POST", "/api/system/shutdown", "", "{}").await;
        assert!(unauth.starts_with("HTTP/1.1 401"));

        let cancel_r = http_req(
            addr,
            "POST",
            "/api/system/cancel-all",
            "Authorization: Bearer kill-tok\r\n",
            "{}",
        )
        .await;
        assert!(cancel_r.starts_with("HTTP/1.1 200 OK") && cancel_r.contains("\"ok\":true"));

        let ok = http_req(
            addr,
            "POST",
            "/api/system/shutdown",
            "Authorization: Bearer kill-tok\r\n",
            r#"{"mode":"agent_only"}"#,
        )
        .await;
        assert!(ok.starts_with("HTTP/1.1 200 OK") && ok.contains("\"shutting_down\""));

        tokio::time::timeout(Duration::from_secs(2), shutdown.notified())
            .await
            .expect("shutdown notify should fire");

        srv.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_context_get_edit_summary_and_resend_api() {
        use nine_agent_core::AgentConfig;
        use nine_core_client::{MockInferenceBackend, MockTurnStep};

        let tmp = std::env::temp_dir().join(format!("nine_web_ctx_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let cfg = AgentConfig::for_workspace(tmp.clone());
        let mock = MockInferenceBackend::new(vec![
            MockTurnStep::text("initial reply"),
            MockTurnStep::text("resent reply"),
        ]);
        let rt = AgentRuntime::with_backend(cfg, Arc::new(mock)).unwrap();
        let sid = rt.new_session().await;
        rt.run_turn_request(TurnRequest::new(sid.clone(), "hello"))
            .await
            .unwrap();

        let state = AppState::new(rt.clone(), Some("ctx-tok".to_string()));
        let app = build_router_with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let auth = "Authorization: Bearer ctx-tok\r\n";
        let unauth = http_req(addr, "GET", &format!("/api/sessions/{sid}/context"), "", "").await;
        assert!(unauth.starts_with("HTTP/1.1 401"));

        let get_r = http_req(
            addr,
            "GET",
            &format!("/api/sessions/{sid}/context"),
            auth,
            "",
        )
        .await;
        assert!(get_r.starts_with("HTTP/1.1 200 OK") && get_r.contains("initial reply"));

        let edit_r = http_req(
            addr,
            "PUT",
            &format!("/api/sessions/{sid}/context/messages/1"),
            auth,
            r#"{"content":"updated reply"}"#,
        )
        .await;
        assert!(edit_r.starts_with("HTTP/1.1 200 OK") && edit_r.contains("updated reply"));

        let bad_replace = http_req(
            addr,
            "PUT",
            &format!("/api/sessions/{sid}/context/messages"),
            auth,
            r#"{"messages":[{"role":"tool","tool_call_id":"orphan","content":"bad"}]}"#,
        )
        .await;
        assert!(bad_replace.starts_with("HTTP/1.1 400"));

        let sum_r = http_req(
            addr,
            "PUT",
            &format!("/api/sessions/{sid}/context/summary"),
            auth,
            r#"{"summary":{"version":1,"current_objective":"ship ctx ui","completed_tasks":[],"pending_tasks":[],"confirmed_decisions":[],"rejected_alternatives":[],"spec_revisions":[],"user_requirements":[],"technical_constraints":[],"modified_files":[],"important_parameters":{},"known_issues":[],"verification_results":[],"next_actions":[],"source_message_refs":[]}}"#,
        )
        .await;
        assert!(sum_r.starts_with("HTTP/1.1 200 OK") && sum_r.contains("ship ctx ui"));

        let resend_r = http_req(
            addr,
            "POST",
            &format!("/api/sessions/{sid}/context/resend"),
            auth,
            r#"{"index":0,"content":"hello again"}"#,
        )
        .await;
        assert!(resend_r.starts_with("HTTP/1.1 202"));

        // Wait for async resent turn to finish cleanly
        for _ in 0..40 {
            let msgs = rt.messages_for(&sid).await;
            if msgs.len() == 2 && msgs[1].content.as_deref() == Some("resent reply") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let final_msgs = rt.messages_for(&sid).await;
        assert_eq!(final_msgs.len(), 2);
        assert_eq!(final_msgs[0].content.as_deref(), Some("hello again"));
        assert_eq!(final_msgs[1].content.as_deref(), Some("resent reply"));

        srv.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_workspace_media_nested_and_traversal_blocked() {
        let tmp = std::env::temp_dir().join(format!("nine_web_media_{}", uuid::Uuid::new_v4()));
        let nested_art = tmp.join("artifacts").join("sub").join("renders");
        let ws_img_dir = tmp.join("renders");
        std::fs::create_dir_all(&nested_art).unwrap();
        std::fs::create_dir_all(&ws_img_dir).unwrap();
        // Minimal 1x1 PNG bytes
        let png_bytes: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
        std::fs::write(nested_art.join("front.png"), png_bytes).unwrap();
        std::fs::write(ws_img_dir.join("out.jpg"), [0xFF, 0xD8, 0xFF, 0xE0]).unwrap();
        std::fs::write(tmp.join("evil.svg"), "<svg><script>alert(1)</script></svg>").unwrap();
        std::fs::write(tmp.join("secret.txt"), "nope").unwrap();

        let cfg = AgentConfig::for_workspace(tmp.clone());
        let rt = AgentRuntime::new(cfg).unwrap();
        let state = AppState::new(rt, Some("m-tok".to_string()));
        let app = build_router_with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let auth = "Authorization: Bearer m-tok\r\n";
        let unauth = http_req(
            addr,
            "GET",
            "/api/workspace-media?path=artifacts/sub/renders/front.png",
            "",
            "",
        )
        .await;
        assert!(unauth.starts_with("HTTP/1.1 401"));

        let ok_art = http_req(
            addr,
            "GET",
            "/api/workspace-media?path=artifacts/sub/renders/front.png",
            auth,
            "",
        )
        .await;
        assert!(
            ok_art.starts_with("HTTP/1.1 200 OK") && ok_art.contains("image/png"),
            "nested artifact png failed: {ok_art}"
        );

        let ok_ws = http_req(
            addr,
            "GET",
            "/api/workspace-media?path=renders/out.jpg",
            auth,
            "",
        )
        .await;
        assert!(ok_ws.starts_with("HTTP/1.1 200 OK") && ok_ws.contains("image/jpeg"));

        let bad_trav = http_req(
            addr,
            "GET",
            "/api/workspace-media?path=../secret.png",
            auth,
            "",
        )
        .await;
        assert!(bad_trav.starts_with("HTTP/1.1 403"));

        let bad_svg = http_req(addr, "GET", "/api/workspace-media?path=evil.svg", auth, "").await;
        assert!(bad_svg.starts_with("HTTP/1.1 403"));

        let bad_txt = http_req(
            addr,
            "GET",
            "/api/workspace-media?path=secret.txt",
            auth,
            "",
        )
        .await;
        assert!(bad_txt.starts_with("HTTP/1.1 403"));

        srv.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
