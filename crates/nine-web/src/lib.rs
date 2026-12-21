//! Embedded Axum HTTP + WebSocket Web Coding Agent IDE (`127.0.0.1:9195`)
//! & Dedicated Smartphone Access PWA Server (`0.0.0.0:9196`, `/m`, Token/Cookie Auth + QR).
//!
//! All Desktop & Mobile UI assets are embedded directly inside the compiled Rust binary (`include_str!`).

use anyhow::Result;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as AxPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::Local;
use futures_util::{SinkExt, StreamExt};
use nine_agent_core::AgentRuntime;
use nine_protocol::{ApprovalDecision, ApprovalMode};
use qrcode::render::{svg, unicode};
use qrcode::QrCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use subtle::ConstantTimeEq;

const INDEX_HTML: &str = include_str!("../assets/index.html");
const STYLES_CSS: &str = include_str!("../assets/styles.css");
const APP_JS: &str = include_str!("../assets/app.js");
const MOBILE_HTML: &str = include_str!("../assets/mobile.html");
const MOBILE_CSS: &str = include_str!("../assets/mobile.css");
const MOBILE_JS: &str = include_str!("../assets/mobile.js");
const MANIFEST_JSON: &str = include_str!("../assets/manifest.json");
const ICON_SVG: &str = include_str!("../assets/icon.svg");

const AUTH_COOKIE_NAME: &str = "nine_agent_token";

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
}

impl AppState {
    pub fn new(runtime: Arc<AgentRuntime>, web_token: Option<String>) -> Self {
        Self {
            runtime,
            web_token,
            mobile_default_root: false,
            mobile_info: None,
        }
    }
}

pub fn generate_access_token() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// Detects the machine's primary outbound LAN IPv4 address using the OS routing table
/// (UDP connect does not transmit any packet on the wire).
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
    Router::new()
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
        .route("/api/mobile/info", get(api_mobile_info))
        .route("/api/tools", get(api_tools))
        .route("/api/mode", post(api_set_mode))
        .route("/api/profile", post(api_switch_profile))
        .route("/api/undo", post(api_undo))
        .route("/api/compact", post(api_compact))
        .route("/api/clear", post(api_clear))
        .route("/api/pc/screenshot", post(api_pc_screenshot))
        .route("/api/pc/windows", get(api_pc_windows))
        .route("/api/git/diff", get(api_git_diff))
        .route("/api/files", get(api_files))
        .route("/api/file", get(api_read_file))
        .route("/api/memory", get(api_memory_list).post(api_memory_create))
        .route("/api/memory/{id}", delete(api_memory_delete))
        .route("/api/memory/{id}/pin", post(api_memory_pin))
        .route("/api/sessions", get(api_sessions).post(api_session_new))
        .route(
            "/api/sessions/{id}",
            get(api_session_get).delete(api_session_delete),
        )
        .route("/api/sessions/{id}/resume", post(api_session_resume))
        .route("/api/sessions/{id}/switch", post(api_session_switch))
        .route("/api/artifacts/{filename}", get(api_artifact))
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
    let app = build_router_with_state(state);
    let addr: SocketAddr = format!("{host}:{port}").parse()?;
    println!("[NINE-Agent Web IDE] Listening on http://{addr}");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

/// Runs a dedicated smartphone-access server (defaults `/` -> `/m` mobile PWA UI)
/// with mandatory token authentication (auto-generated if omitted).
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

    let state = AppState {
        runtime,
        web_token: Some(effective_token),
        mobile_default_root: true,
        mobile_info: Some(info),
    };
    let app = build_router_with_state(state);
    let addr: SocketAddr = format!("{host}:{port}").parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

/// Runs Desktop Web IDE (`host:port`) AND Dedicated Smartphone Server (`mobile_host:mobile_port`)
/// simultaneously sharing the EXACT SAME `AgentRuntime` (live synced chat, approvals, checkpoints, telemetry).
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

    let desktop_state = AppState {
        runtime: runtime.clone(),
        web_token,
        mobile_default_root: false,
        mobile_info: Some(info.clone()),
    };
    let mobile_state = AppState {
        runtime,
        web_token: Some(effective_mobile_token),
        mobile_default_root: true,
        mobile_info: Some(info),
    };

    let desktop_addr: SocketAddr = format!("{host}:{port}").parse()?;
    let mobile_addr: SocketAddr = format!("{mobile_host}:{mobile_port}").parse()?;
    println!("[NINE-Agent Web IDE] Desktop listener on http://{desktop_addr}");
    println!("[NINE-Agent Mobile ] Smartphone listener on http://{mobile_addr}");

    let desktop_listener = tokio::net::TcpListener::bind(desktop_addr).await?;
    let mobile_listener = tokio::net::TcpListener::bind(mobile_addr).await?;

    let desktop_app = build_router_with_state(desktop_state);
    let mobile_app = build_router_with_state(mobile_state);

    tokio::try_join!(
        async {
            axum::serve(desktop_listener, desktop_app)
                .await
                .map_err(anyhow::Error::from)
        },
        async {
            axum::serve(mobile_listener, mobile_app)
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

async fn ws_handler(ws: WebSocketUpgrade, State(state): State<AppState>) -> impl IntoResponse {
    let rt = state.runtime.clone();
    ws.on_upgrade(move |socket| handle_ws(socket, rt))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum ClientWsAction {
    Send {
        text: String,
        #[serde(default)]
        session_id: Option<String>,
    },
    Approve {
        request_id: String,
        decision: ApprovalDecision,
    },
    SetMode {
        mode: String,
    },
}

async fn handle_ws(socket: WebSocket, rt: Arc<AgentRuntime>) {
    let (mut sink, mut stream) = socket.split();
    let mut rx = rt.subscribe();

    let send_task = tokio::spawn(async move {
        while let Ok(ev) = rx.recv().await {
            if let Ok(txt) = serde_json::to_string(&ev) {
                if sink.send(Message::Text(txt.into())).await.is_err() {
                    break;
                }
            }
        }
    });

    while let Some(Ok(msg)) = stream.next().await {
        if let Message::Text(txt) = msg {
            if let Ok(act) = serde_json::from_str::<ClientWsAction>(&txt) {
                match act {
                    ClientWsAction::Send { text, session_id } => {
                        let r = rt.clone();
                        tokio::spawn(async move {
                            if let Some(id) = session_id {
                                let _ = r.switch_session(&id).await;
                            }
                            let _ = r.run_turn(&text).await;
                        });
                    }
                    ClientWsAction::Approve {
                        request_id,
                        decision,
                    } => {
                        rt.resolve_approval(&request_id, decision).await;
                    }
                    ClientWsAction::SetMode { mode } => {
                        if let Some(m) = ApprovalMode::parse(&mode) {
                            rt.set_approval_mode(m).await;
                        }
                    }
                }
            }
        }
    }
    send_task.abort();
}

async fn api_state(State(state): State<AppState>) -> Json<Value> {
    let rt = state.runtime.clone();
    let tel = rt.fetch_telemetry().await;
    Json(json!({
        "session_id": rt.session_id().await,
        "session_title": rt.session_title().await,
        "workspace": rt.config.workspace.to_string_lossy(),
        "approval_mode": rt.approval_mode().await.as_str(),
        "estimated_context_tokens": rt.estimate_context_tokens().await,
        "memory_count": rt.tool_ctx.store.memory_count(),
        "checkpoints": rt.checkpoints(),
        "tool_count": rt.registry.names().len(),
        "api_base": rt.config.client.api_base,
        "model": rt.config.client.model,
        "mobile_enabled": state.mobile_info.as_ref().map(|m| m.enabled).unwrap_or(false),
        "telemetry": tel,
        "messages": rt.messages_snapshot().await,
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
    let rt = state.runtime.clone();
    Json(json!({ "tools": rt.registry.definitions() }))
}

#[derive(Deserialize)]
struct ModeReq {
    mode: String,
}
async fn api_set_mode(
    State(state): State<AppState>,
    Json(req): Json<ModeReq>,
) -> impl IntoResponse {
    let rt = state.runtime.clone();
    if let Some(m) = ApprovalMode::parse(&req.mode) {
        rt.set_approval_mode(m).await;
        (StatusCode::OK, Json(json!({ "approval_mode": m.as_str() })))
    } else {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid mode" })),
        )
    }
}

#[derive(Deserialize)]
struct ProfileReq {
    profile: String,
}
async fn api_switch_profile(
    State(state): State<AppState>,
    Json(req): Json<ProfileReq>,
) -> impl IntoResponse {
    let rt = state.runtime.clone();
    match rt
        .tool_ctx
        .llm_client
        .switch_nine_core_profile(&req.profile, None)
        .await
    {
        Ok(v) => (StatusCode::OK, Json(v)),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": e.to_string() })),
        ),
    }
}

async fn api_undo(State(state): State<AppState>) -> Json<Value> {
    let rt = state.runtime.clone();
    match rt.tool_ctx.checkpoints.undo_last() {
        Ok(Some(msg)) => Json(json!({ "ok": true, "message": msg })),
        Ok(None) => Json(json!({ "ok": false, "message": "No checkpoints to undo" })),
        Err(e) => Json(json!({ "ok": false, "message": e.to_string() })),
    }
}

async fn api_compact(State(state): State<AppState>) -> Json<Value> {
    let rt = state.runtime.clone();
    match rt.compact_history().await {
        Ok(msg) => Json(json!({ "ok": true, "message": msg })),
        Err(e) => Json(json!({ "ok": false, "message": e.to_string() })),
    }
}

async fn api_clear(State(state): State<AppState>) -> Json<Value> {
    let rt = state.runtime.clone();
    let _ = rt.try_handle_slash_command("/clear").await;
    Json(json!({
        "ok": true,
        "session_id": rt.session_id().await,
    }))
}

async fn api_pc_screenshot(State(state): State<AppState>) -> Json<Value> {
    let rt = state.runtime.clone();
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
    let rt = state.runtime.clone();
    let Some(tool) = rt.registry.get("pc_list_windows") else {
        return Json(json!({ "ok": false, "error": "pc_list_windows tool unavailable" }));
    };
    match tool.execute(json!({}), &rt.tool_ctx).await {
        Ok(out) => Json(json!({ "ok": out.ok, "content": out.content })),
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

async fn api_git_diff(State(state): State<AppState>) -> Json<Value> {
    let rt = state.runtime.clone();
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
    let rt = state.runtime.clone();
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

async fn api_read_file(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let rt = state.runtime.clone();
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

async fn api_memory_list(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let rt = state.runtime.clone();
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
    Json(json!({ "memories": res.unwrap_or_default() }))
}

#[derive(Deserialize)]
struct CreateMemoryReq {
    title: String,
    content: String,
    #[serde(default = "default_cat")]
    category: String,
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
) -> Json<Value> {
    let rt = state.runtime.clone();
    match rt.tool_ctx.store.memory_store(
        &rt.tool_ctx.memory_scope,
        &req.category,
        &req.title,
        &req.content,
        &[],
        req.importance,
        req.pinned,
    ) {
        Ok(m) => Json(json!({ "ok": true, "memory": m })),
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

async fn api_memory_delete(State(state): State<AppState>, AxPath(id): AxPath<i64>) -> Json<Value> {
    let rt = state.runtime.clone();
    let ok = rt.tool_ctx.store.memory_delete(id).unwrap_or(false);
    Json(json!({ "ok": ok }))
}

#[derive(Deserialize)]
struct PinReq {
    pinned: bool,
}
async fn api_memory_pin(
    State(state): State<AppState>,
    AxPath(id): AxPath<i64>,
    Json(req): Json<PinReq>,
) -> Json<Value> {
    let rt = state.runtime.clone();
    let ok = rt
        .tool_ctx
        .store
        .memory_set_pinned(id, req.pinned)
        .unwrap_or(false);
    Json(json!({ "ok": ok }))
}

async fn api_sessions(State(state): State<AppState>) -> Json<Value> {
    let rt = state.runtime.clone();
    let active = rt.session_id().await;
    let mut sessions = rt.session_summaries().await;
    for s in &mut sessions {
        s.workspace = rt.config.workspace.to_string_lossy().to_string();
    }
    // Merge persisted sessions not yet loaded in memory.
    for s in rt.list_sessions().await.unwrap_or_default() {
        if !sessions.iter().any(|x| x.id == s.id) {
            sessions.push(s);
        }
    }
    sessions.sort_by_key(|a| std::cmp::Reverse(a.message_count));
    Json(json!({ "active_session_id": active, "sessions": sessions }))
}

async fn api_session_new(State(state): State<AppState>) -> Json<Value> {
    let rt = state.runtime.clone();
    let id = rt.new_session().await;
    Json(json!({ "ok": true, "session_id": id, "messages": [] }))
}

async fn api_session_get(State(state): State<AppState>, AxPath(id): AxPath<String>) -> Json<Value> {
    let rt = state.runtime.clone();
    let _ = rt.switch_session(&id).await;
    Json(json!({
        "ok": true,
        "session_id": id,
        "messages": rt.messages_for(&id).await,
    }))
}

async fn api_session_delete(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
) -> Json<Value> {
    let rt = state.runtime.clone();
    let ok = rt.delete_session(&id).await.is_ok();
    Json(json!({ "ok": ok, "active_session_id": rt.session_id().await }))
}

async fn api_session_switch(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
) -> Json<Value> {
    let rt = state.runtime.clone();
    match rt.switch_session(&id).await {
        Ok(()) => Json(json!({
            "ok": true,
            "session_id": id,
            "messages": rt.messages_for(&id).await,
        })),
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

async fn api_session_resume(
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
) -> Json<Value> {
    let rt = state.runtime.clone();
    match rt.resume_session(&id).await {
        Ok(sum) => {
            Json(json!({ "ok": true, "session": sum, "messages": rt.messages_snapshot().await }))
        }
        Err(e) => Json(json!({ "ok": false, "error": e.to_string() })),
    }
}

async fn api_artifact(
    State(state): State<AppState>,
    AxPath(filename): AxPath<String>,
) -> impl IntoResponse {
    let rt = state.runtime.clone();
    let safe_name = std::path::Path::new(&filename)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let path = rt.config.artifacts_dir.join(safe_name);
    match std::fs::read(&path) {
        Ok(bytes) => (StatusCode::OK, [(header::CONTENT_TYPE, "image/png")], bytes).into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "Artifact not found").into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nine_agent_core::AgentConfig;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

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
        let tmp = std::env::temp_dir().join(format!(
            "nine_web_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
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

        let root_resp = http_get(addr, "/").await;
        assert!(root_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(root_resp.contains("NINE-Agent"));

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
        assert!(http_get(addr, "/app.js")
            .await
            .starts_with("HTTP/1.1 200 OK"));

        let tools_resp = http_get(addr, "/api/tools").await;
        assert!(tools_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(
            tools_resp.contains("apply_patch")
                && tools_resp.contains("pc_screenshot")
                && tools_resp.contains("browser_navigate")
        );

        let mem_resp = http_get(addr, "/api/memory").await;
        assert!(mem_resp.starts_with("HTTP/1.1 200 OK"));

        srv.abort();
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_mobile_auth_bearer_cookie_magic_link_and_qr() {
        let tmp = std::env::temp_dir().join(format!(
            "nine_web_auth_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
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
        };
        let app = build_router_with_state(state);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // Mobile root redirects to /m; health and mobile UI assets stay public.
        assert!(http_get(addr, "/").await.starts_with("HTTP/1.1 307"));
        assert!(http_get(addr, "/m").await.starts_with("HTTP/1.1 200 OK"));
        assert!(http_get(addr, "/health")
            .await
            .starts_with("HTTP/1.1 200 OK"));

        // Magic URL /m?token=... sets HttpOnly session cookie and redirects to clean /m.
        let magic = http_get(addr, "/m?token=secret-token").await;
        assert!(magic.starts_with("HTTP/1.1 307"), "magic={magic}");
        assert!(magic.contains("set-cookie: nine_agent_token=secret-token"));

        // API rejects unauthenticated / wrong token.
        assert!(http_get(addr, "/api/tools")
            .await
            .starts_with("HTTP/1.1 401"));
        assert!(http_get_auth(addr, "/api/tools", Some("wrong"))
            .await
            .starts_with("HTTP/1.1 401"));

        // Bearer, Cookie, and Query tokens all authorize /api/* cleanly.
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

        // POST /api/auth/login sets session cookie on valid token.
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
}
