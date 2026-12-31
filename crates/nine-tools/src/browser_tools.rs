//! Pure-Rust Chrome DevTools Protocol (CDP) Browser Automation + HTTP Web Fetch.
//! Launches an isolated Chrome/Edge instance with a temporary profile (never touches user profiles)
//! and drives it over native WebSockets (`tokio-tungstenite`).

use crate::{AgentTool, ToolContext};
use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use nine_protocol::{ToolOutput, ToolRisk};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::process::Child;
use tokio::sync::Mutex;
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};
use tokio_util::sync::CancellationToken;

struct BrowserSession {
    child: Child,
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: u64,
    user_data_dir: PathBuf,
    port: u16,
    /// W3: kill-on-close Job Object. Held for the session lifetime so the
    /// OS reaps the Chromium tree even on abnormal parent exit. Dropping
    /// the session closes the job handle (after `close()` reaps explicitly).
    _job: Option<crate::proc_tree::JobGuard>,
}

impl BrowserSession {
    /// Best-effort synchronous tree reap for `Drop` (no async runtime
    /// available). `kill_on_drop` only kills the direct child on Windows;
    /// the Job Object (when assigned) kills the tree when `_job` drops
    /// right after this. Without a job, this is the last resort.
    fn reap_tree_sync(&mut self) {
        if let Some(pid) = self.child.id() {
            let outcome = crate::proc_tree::kill_process_tree_sync(pid);
            if !outcome.is_tree_killed() {
                tracing::warn!(
                    ?outcome,
                    "browser session drop: process tree may still be alive"
                );
            }
        }
    }
}

impl Drop for BrowserSession {
    fn drop(&mut self) {
        self.reap_tree_sync();
        // `_job` drops after this body, closing the job handle and
        // triggering KILL_ON_JOB_CLOSE for any surviving descendants.
        let _ = std::fs::remove_dir_all(&self.user_data_dir);
    }
}

impl BrowserSession {
    async fn send_cdp(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let payload = json!({ "id": id, "method": method, "params": params });
        self.ws
            .send(Message::Text(payload.to_string().into()))
            .await?;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        while tokio::time::Instant::now() < deadline {
            let msg = tokio::time::timeout(Duration::from_secs(15), self.ws.next())
                .await
                .map_err(|_| anyhow!("CDP response timed out for {method}"))?;
            let Some(Ok(frame)) = msg else {
                return Err(anyhow!("CDP WebSocket closed while waiting for {method}"));
            };
            if let Message::Text(txt) = frame {
                if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                    if v.get("id").and_then(|x| x.as_u64()) == Some(id) {
                        if let Some(err) = v.get("error") {
                            return Err(anyhow!("CDP error in {method}: {err}"));
                        }
                        return Ok(v.get("result").cloned().unwrap_or(Value::Null));
                    }
                }
            }
        }
        Err(anyhow!("CDP timeout waiting for id={id} ({method})"))
    }
}

#[derive(Clone, Default)]
pub struct BrowserManager {
    inner: Arc<Mutex<Option<BrowserSession>>>,
}

pub fn find_chromium_binary() -> Option<PathBuf> {
    let candidates = [
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
    ];
    for c in candidates {
        let p = PathBuf::from(c);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

impl BrowserManager {
    pub async fn ensure_launched(&self, headless: bool) -> Result<String> {
        let mut guard = self.inner.lock().await;
        if let Some(sess) = guard.as_ref() {
            return Ok(format!("Browser already running on CDP port {}", sess.port));
        }

        let bin = find_chromium_binary()
            .ok_or_else(|| anyhow!("Neither Chrome nor Microsoft Edge found on this system"))?;

        // Up to 2 attempts, each with a FRESH unique profile dir: a stale
        // profile lock from a previous orphaned instance must not poison
        // the retry. On failure the tree is reaped before retrying.
        for attempt in 0..2u8 {
            let result = self.launch_once(&bin, headless, attempt).await;
            match result {
                Ok(sess) => {
                    let port = sess.port;
                    *guard = Some(sess);
                    return Ok(format!("Browser launched on CDP port {port}"));
                }
                Err(e) if attempt == 0 => {
                    tracing::warn!(error = %e, "browser launch attempt 1 failed; retrying with fresh profile");
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
        unreachable!("launch loop always returns")
    }

    async fn launch_once(
        &self,
        bin: &Path,
        headless: bool,
        _attempt: u8,
    ) -> Result<BrowserSession> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        drop(listener);

        let profile_dir =
            std::env::temp_dir().join(format!("nine_agent_cdp_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&profile_dir)?;

        let mut cmd = tokio::process::Command::new(bin);
        cmd.arg(format!("--remote-debugging-port={port}"))
            .arg(format!("--user-data-dir={}", profile_dir.display()))
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--window-size=1280,900")
            .arg("about:blank");
        if headless {
            cmd.arg("--headless=new");
        }
        cmd.stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);

        // W3: spawn suspended, assign to a kill-on-close Job Object, then
        // resume (Windows refuses Job assignment for running processes).
        #[cfg(windows)]
        cmd.creation_flags(0x0000_0004); // CREATE_SUSPENDED
        let mut child = cmd
            .spawn()
            .with_context(|| format!("Failed to spawn {}", bin.display()))?;
        let job = child
            .id()
            .and_then(crate::proc_tree::JobGuard::assign_suspended);

        // Poll `/json/list` until a page target WS URL appears
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()?;
        let list_url = format!("http://127.0.0.1:{port}/json/list");
        let mut ws_url: Option<String> = None;
        for _ in 0..40 {
            if let Ok(resp) = http.get(&list_url).send().await {
                if let Ok(arr) = resp.json::<Vec<Value>>().await {
                    if let Some(target) = arr
                        .iter()
                        .find(|t| t.get("type").and_then(|x| x.as_str()) == Some("page"))
                    {
                        if let Some(u) = target.get("webSocketDebuggerUrl").and_then(|x| x.as_str())
                        {
                            ws_url = Some(u.to_string());
                            break;
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let Some(ws_url) = ws_url else {
            let outcome = crate::proc_tree::reap_child_tree(&mut child).await;
            if !outcome.is_tree_reaped() {
                tracing::warn!(
                    ?outcome,
                    "browser launch timeout: process tree may still be alive"
                );
            }
            let _ = std::fs::remove_dir_all(&profile_dir);
            return Err(anyhow!(
                "Timed out waiting for Chromium CDP endpoint on port {port}"
            ));
        };

        let (ws, _) = match connect_async(&ws_url).await {
            Ok(pair) => pair,
            Err(e) => {
                let outcome = crate::proc_tree::reap_child_tree(&mut child).await;
                if !outcome.is_tree_reaped() {
                    tracing::warn!(
                        ?outcome,
                        "browser ws connect failed: process tree may still be alive"
                    );
                }
                let _ = std::fs::remove_dir_all(&profile_dir);
                return Err(anyhow!("CDP WS connect failed ({ws_url}): {e}"));
            }
        };
        // W3: job guard already assigned at spawn; keep it alive until
        // the session is closed (dropping it kills the Chromium tree).
        if job.is_none() {
            tracing::warn!("browser launch: Job Object assignment failed; falling back to explicit taskkill reaping");
        }
        let mut sess = BrowserSession {
            child,
            ws,
            next_id: 0,
            user_data_dir: profile_dir,
            port,
            _job: job,
        };
        let _ = sess.send_cdp("Page.enable", json!({})).await;
        let _ = sess.send_cdp("Runtime.enable", json!({})).await;
        Ok(sess)
    }

    pub async fn close(&self) -> Result<String> {
        let mut guard = self.inner.lock().await;
        if let Some(mut sess) = guard.take() {
            let _ = sess.ws.close(None).await;
            // W1: reap the whole Chromium tree before dropping the child.
            let outcome = crate::proc_tree::reap_child_tree(&mut sess.child).await;
            if !outcome.is_tree_reaped() {
                tracing::warn!(?outcome, "browser close: process tree may still be alive");
            }
            // W2: retry profile removal once after 500ms (Chromium may
            // still hold file handles); record the final failure.
            let mut removed = std::fs::remove_dir_all(&sess.user_data_dir);
            if removed.is_err() {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                removed = std::fs::remove_dir_all(&sess.user_data_dir);
            }
            if let Err(e) = removed {
                tracing::error!(error = %e, path = %sess.user_data_dir.display(), "browser close: profile removal failed after retry");
                // Drop reaps the tree again (idempotent) and retries
                // profile removal; report the failure honestly.
                drop(sess);
                return Ok("Closed isolated browser session, but temporary profile removal failed after retry.".into());
            }
            drop(sess);
            Ok("Closed isolated browser session and cleaned temporary profile.".into())
        } else {
            Ok("No active browser session.".into())
        }
    }

    async fn eval_js(&self, expression: &str) -> Result<Value> {
        let mut guard = self.inner.lock().await;
        let sess = guard.as_mut().ok_or_else(|| {
            anyhow!("No active browser session. Call browser_launch or browser_navigate first.")
        })?;
        let res = sess
            .send_cdp(
                "Runtime.evaluate",
                json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
            )
            .await?;
        if let Some(exc) = res.get("exceptionDetails") {
            return Err(anyhow!("JS exception: {exc}"));
        }
        Ok(res.pointer("/result/value").cloned().unwrap_or(Value::Null))
    }
}

pub struct BrowserLaunchTool;
#[async_trait]
impl AgentTool for BrowserLaunchTool {
    fn name(&self) -> &str {
        "browser_launch"
    }
    fn description(&self) -> &str {
        "Launch an isolated Chrome/Edge browser session controlled via native CDP WebSocket."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::SystemAction
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "headless": { "type": "boolean", "description": "Run headless (default true; set false to show window)" }
            }
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let headless = args
            .get("headless")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let msg = ctx.browser.ensure_launched(headless).await?;
        Ok(ToolOutput::ok(msg))
    }
}

pub struct BrowserNavigateTool;
#[async_trait]
impl AgentTool for BrowserNavigateTool {
    fn name(&self) -> &str {
        "browser_navigate"
    }
    fn description(&self) -> &str {
        "Navigate the CDP browser to a URL (auto-launches headless browser if not running)."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::SystemAction
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "Target http(s):// URL" },
                "headless": { "type": "boolean", "description": "Default true if auto-launching" }
            },
            "required": ["url"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let url = args
            .get("url")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'url'"))?;
        let headless = args
            .get("headless")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        ctx.browser.ensure_launched(headless).await?;
        {
            let mut guard = ctx.browser.inner.lock().await;
            let sess = guard
                .as_mut()
                .ok_or_else(|| anyhow!("Browser session was closed before navigation completed"))?;
            sess.send_cdp("Page.navigate", json!({ "url": url }))
                .await?;
        }
        tokio::time::sleep(Duration::from_millis(1200)).await;
        let title = ctx
            .browser
            .eval_js("document.title")
            .await
            .unwrap_or(json!(""));
        Ok(ToolOutput::ok(format!(
            "Navigated to {url} | title: {}",
            title.as_str().unwrap_or("")
        )))
    }
}

pub struct BrowserSnapshotTool;
#[async_trait]
impl AgentTool for BrowserSnapshotTool {
    fn name(&self) -> &str {
        "browser_snapshot"
    }
    fn description(&self) -> &str {
        "Extract current page title, URL, visible text excerpt, and an indexed list of interactive elements (links, buttons, inputs) with CSS selectors."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }
    async fn execute(&self, _args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let js = r#"(() => {
            const els = Array.from(document.querySelectorAll('a,button,input,textarea,select,[role="button"]'))
              .filter(e => { const r = e.getBoundingClientRect(); return r.width > 1 && r.height > 1; })
              .slice(0, 60)
              .map((e, idx) => {
                e.setAttribute('data-nine-idx', String(idx));
                const r = e.getBoundingClientRect();
                const txt = (e.innerText || e.value || e.placeholder || e.getAttribute('aria-label') || '').trim().slice(0, 70);
                return { idx, tag: e.tagName.toLowerCase(), id: e.id || '', text: txt, x: Math.round(r.x + r.width/2), y: Math.round(r.y + r.height/2) };
              });
            return {
              url: location.href,
              title: document.title,
              text: (document.body?.innerText || '').replace(/\s+/g, ' ').trim().slice(0, 5000),
              elements: els
            };
        })()"#;
        let val = ctx.browser.eval_js(js).await?;
        let url = val.get("url").and_then(|v| v.as_str()).unwrap_or("");
        let title = val.get("title").and_then(|v| v.as_str()).unwrap_or("");
        let text = val.get("text").and_then(|v| v.as_str()).unwrap_or("");
        let mut out = format!("URL: {url}\nTitle: {title}\n\n--- Interactive Elements ---\n");
        if let Some(arr) = val.get("elements").and_then(|v| v.as_array()) {
            for e in arr {
                out.push_str(&format!(
                    "[{}] <{}> id='{}' \"{}\" ({},{})\n",
                    e["idx"],
                    e["tag"].as_str().unwrap_or(""),
                    e["id"].as_str().unwrap_or(""),
                    e["text"].as_str().unwrap_or(""),
                    e["x"],
                    e["y"]
                ));
            }
        }
        out.push_str("\n--- Visible Text ---\n");
        out.push_str(text);
        let mut res = ToolOutput::ok(out);
        res.metadata = Some(val);
        Ok(res)
    }
}

pub struct BrowserClickTool;
#[async_trait]
impl AgentTool for BrowserClickTool {
    fn name(&self) -> &str {
        "browser_click"
    }
    fn description(&self) -> &str {
        "Click an element in the CDP browser by snapshot index (`index`), CSS `selector`, or viewport `(x, y)`."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::SystemAction
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "index": { "type": "integer", "description": "Interactive element index from browser_snapshot" },
                "selector": { "type": "string", "description": "CSS selector" },
                "x": { "type": "number" },
                "y": { "type": "number" }
            }
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        if let Some(idx) = args.get("index").and_then(|v| v.as_u64()) {
            let js = format!(
                "(() => {{ const e = document.querySelector('[data-nine-idx=\"{idx}\"]'); if (!e) return 'not_found'; e.click(); return 'clicked:' + (e.innerText || e.tagName); }})()"
            );
            let r = ctx.browser.eval_js(&js).await?;
            return Ok(ToolOutput::ok(format!(
                "Click [index={idx}]: {}",
                r.as_str().unwrap_or("")
            )));
        }
        if let Some(sel) = args.get("selector").and_then(|v| v.as_str()) {
            let sel_json = serde_json::to_string(sel)?;
            let js = format!(
                "(() => {{ const e = document.querySelector({sel_json}); if (!e) return 'not_found'; e.click(); return 'clicked:' + e.tagName; }})()"
            );
            let r = ctx.browser.eval_js(&js).await?;
            return Ok(ToolOutput::ok(format!(
                "Click '{sel}': {}",
                r.as_str().unwrap_or("")
            )));
        }
        if let (Some(x), Some(y)) = (
            args.get("x").and_then(|v| v.as_f64()),
            args.get("y").and_then(|v| v.as_f64()),
        ) {
            let mut guard = ctx.browser.inner.lock().await;
            let sess = guard.as_mut().ok_or_else(|| anyhow!("No active browser"))?;
            sess.send_cdp("Input.dispatchMouseEvent", json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1 })).await?;
            sess.send_cdp("Input.dispatchMouseEvent", json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1 })).await?;
            return Ok(ToolOutput::ok(format!(
                "Dispatched CDP click at ({x}, {y})"
            )));
        }
        Ok(ToolOutput::err("Provide 'index', 'selector', or ('x','y')"))
    }
}

pub struct BrowserTypeTool;
#[async_trait]
impl AgentTool for BrowserTypeTool {
    fn name(&self) -> &str {
        "browser_type"
    }
    fn description(&self) -> &str {
        "Focus an input by snapshot `index` or CSS `selector` and type `text` (optionally pressing Enter)."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::SystemAction
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "index": { "type": "integer" },
                "selector": { "type": "string" },
                "text": { "type": "string" },
                "press_enter": { "type": "boolean" }
            },
            "required": ["text"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let text = args
            .get("text")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'text'"))?;
        let press_enter = args
            .get("press_enter")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let target_sel = if let Some(idx) = args.get("index").and_then(|v| v.as_u64()) {
            format!("[data-nine-idx=\"{idx}\"]")
        } else if let Some(s) = args.get("selector").and_then(|v| v.as_str()) {
            s.to_string()
        } else {
            return Ok(ToolOutput::err("Provide 'index' or 'selector'"));
        };
        let sel_j = serde_json::to_string(&target_sel)?;
        let txt_j = serde_json::to_string(text)?;
        let js = format!(
            "(() => {{ const e = document.querySelector({sel_j}); if (!e) return 'not_found'; e.focus(); e.value = {txt_j}; e.dispatchEvent(new Event('input', {{bubbles:true}})); e.dispatchEvent(new Event('change', {{bubbles:true}})); return 'ok'; }})()"
        );
        let r = ctx.browser.eval_js(&js).await?;
        if press_enter {
            let mut guard = ctx.browser.inner.lock().await;
            if let Some(sess) = guard.as_mut() {
                let _ = sess
                    .send_cdp(
                        "Input.dispatchKeyEvent",
                        json!({ "type": "keyDown", "key": "Enter", "windowsVirtualKeyCode": 13 }),
                    )
                    .await;
                let _ = sess
                    .send_cdp(
                        "Input.dispatchKeyEvent",
                        json!({ "type": "keyUp", "key": "Enter", "windowsVirtualKeyCode": 13 }),
                    )
                    .await;
            }
        }
        Ok(ToolOutput::ok(format!(
            "Typed into {target_sel}: {}",
            r.as_str().unwrap_or("")
        )))
    }
}

pub struct BrowserEvalJsTool;
#[async_trait]
impl AgentTool for BrowserEvalJsTool {
    fn name(&self) -> &str {
        "browser_eval_js"
    }
    fn description(&self) -> &str {
        "Evaluate a JavaScript expression in the active CDP browser page and return its JSON result."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::SystemAction
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "expression": { "type": "string" } },
            "required": ["expression"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let expr = args
            .get("expression")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'expression'"))?;
        let val = ctx.browser.eval_js(expr).await?;
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&val)?))
    }
}

pub struct BrowserScreenshotTool;
#[async_trait]
impl AgentTool for BrowserScreenshotTool {
    fn name(&self) -> &str {
        "browser_screenshot"
    }
    fn description(&self) -> &str {
        "Capture a PNG screenshot of the active CDP browser page to session artifacts."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "filename": { "type": "string" } }
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let fname = args
            .get("filename")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                format!("browser_{}.png", chrono::Utc::now().format("%Y%m%d_%H%M%S"))
            });
        let path = ctx.artifacts_dir.join(&fname);
        let b64 = {
            let mut guard = ctx.browser.inner.lock().await;
            let sess = guard
                .as_mut()
                .ok_or_else(|| anyhow!("No active browser session"))?;
            let r = sess
                .send_cdp("Page.captureScreenshot", json!({ "format": "png" }))
                .await?;
            r.get("data")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("No screenshot data"))?
                .to_string()
        };
        let bytes = base64::engine::general_purpose::STANDARD.decode(b64)?;
        std::fs::create_dir_all(&ctx.artifacts_dir)?;
        std::fs::write(&path, &bytes)?;
        let mut out = ToolOutput::ok(format!(
            "Saved browser screenshot: {} ({} bytes)",
            path.display(),
            bytes.len()
        ));
        out.artifact_path = Some(path.to_string_lossy().to_string());
        Ok(out)
    }
}

pub struct BrowserCloseTool;
#[async_trait]
impl AgentTool for BrowserCloseTool {
    fn name(&self) -> &str {
        "browser_close"
    }
    fn description(&self) -> &str {
        "Close the isolated CDP browser session and remove its temporary profile."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }
    async fn execute(&self, _args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        Ok(ToolOutput::ok(ctx.browser.close().await?))
    }
}

pub struct WebFetchTool;
#[async_trait]
impl AgentTool for WebFetchTool {
    fn name(&self) -> &str {
        "web_fetch"
    }
    fn description(&self) -> &str {
        "Fetch a URL over HTTP(S) and extract clean readable text (lightweight, no browser required)."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "url": { "type": "string" },
                "max_chars": { "type": "integer", "description": "Default 12000" }
            },
            "required": ["url"]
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
        let url = args
            .get("url")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'url'"))?;
        let max_c = args
            .get("max_chars")
            .and_then(|v| v.as_u64())
            .unwrap_or(12_000) as usize;
        let page = match crate::rag_tools::fetch_and_extract_web_page(url, max_c, cancel).await {
            Ok(p) => p,
            Err(e) => {
                return Ok(ToolOutput::err(format!(
                    "web_fetch failed for {}: {}",
                    url,
                    crate::web_search::redact_secrets(&e.to_string())
                )));
            }
        };
        let wrapped =
            crate::web_search::wrap_untrusted_reference("web_fetch", &page.url, &page.text);
        Ok(ToolOutput::ok(format!(
            "Title: {}\nURL: {}\n\n{}",
            page.title, page.url, wrapped
        )))
    }
}
