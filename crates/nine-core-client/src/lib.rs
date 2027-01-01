//! Inference Backend Abstraction (`InferenceBackend`), Cancellation-Aware OpenAI SSE Client,
//! Project NINE-Core Native Integration (real `/nine/*` APIs + hysteresis profile policy),
//! Generic OpenAI-Compatible Fallback, and Scriptable `MockInferenceBackend` for tests/benchmarks.

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use futures_util::StreamExt;
use nine_protocol::{
    BackendCapabilities, ChatMessage, NineCoreTelemetry, ToolCall, ToolCallFunction,
    ToolDefinition, TurnTimings,
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

#[derive(Debug, Error)]
pub enum BackendError {
    #[error("request cancelled")]
    Cancelled,
    #[error("backend unreachable: {0}")]
    Unreachable(String),
    #[error("backend HTTP {status}: {body}")]
    Http { status: u16, body: String },
    #[error("backend protocol error (code={code:?}): {message}")]
    Protocol { code: Option<u16>, message: String },
    #[error("incomplete stream (finish_reason={finish_reason:?}): {reason}")]
    IncompleteStream {
        reason: String,
        finish_reason: Option<String>,
        partial_reasoning: String,
        partial_content: String,
    },
    #[error("stream error: {0}")]
    Stream(String),
    #[error("unsupported operation: {0}")]
    Unsupported(String),
}

impl BackendError {
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Unreachable(_) | Self::Stream(_) | Self::IncompleteStream { .. } => true,
            Self::Http { status, .. } => *status == 429 || *status >= 500,
            Self::Protocol { .. } | Self::Cancelled | Self::Unsupported(_) => false,
        }
    }

    pub fn is_peg_format_error(&self) -> bool {
        matches!(self, Self::Protocol { message, .. } if message.to_ascii_lowercase().contains("peg-native") || message.to_ascii_lowercase().contains("expected") && message.to_ascii_lowercase().contains("format"))
    }
}

#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// Base OpenAI API URL, e.g. `http://127.0.0.1:9191/v1`
    pub api_base: String,
    /// Optional NINE-Core root URL, e.g. `http://127.0.0.1:9191`
    pub nine_core_base: String,
    pub api_key: String,
    pub model: String,
    pub temperature: f32,
    pub top_p: Option<f64>,
    pub top_k: Option<u32>,
    pub min_p: Option<f32>,
    pub max_tokens: u32,
    pub reasoning_effort: String,
    /// Fallback context limit when backend does not report active `ctx`.
    pub default_context_limit: usize,
}

impl ClientConfig {
    /// Opt in only on servers accepting llama.cpp sampling extensions (`top_k`, `min_p`).
    /// Disables llama.cpp's default `min_p = 0.05` to match Meta's `generation_config.json`.
    pub fn use_muse_sampling(&mut self) {
        self.temperature = 1.0;
        self.top_p = Some(0.95);
        self.top_k = Some(64);
        self.min_p = Some(0.0);
    }
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            api_base: "http://127.0.0.1:9191/v1".to_string(),
            nine_core_base: "http://127.0.0.1:9191".to_string(),
            api_key: "nine-local".to_string(),
            model: "Muse-Glimmer-1.5-30B-INT4-Q4_K".to_string(),
            temperature: 0.15,
            top_p: None,
            top_k: None,
            min_p: None,
            max_tokens: 4096,
            reasoning_effort: "low".to_string(),
            default_context_limit: 32_768,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompletionResult {
    pub content: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub timings: TurnTimings,
    pub finish_reason: Option<String>,
    pub done_seen: bool,
    pub incomplete_tool_calls: bool,
    pub unparsed_tool_markup: bool,
}

#[derive(Debug, Clone)]
pub enum StreamChunk {
    Content(String),
    Reasoning(String),
}

/// Callback type for streaming chunks (Send + Sync friendly for trait objects).
pub type ChunkCallback = Box<dyn FnMut(StreamChunk) + Send>;

/// Unified abstraction over Project NINE-Core, generic OpenAI-compatible servers, and mock test backends.
#[async_trait]
pub trait InferenceBackend: Send + Sync {
    fn backend_name(&self) -> &str;
    fn with_effort(&self, _effort: &str) -> Result<Arc<dyn InferenceBackend>, BackendError> {
        Err(BackendError::Unsupported(
            "per-turn reasoning effort".into(),
        ))
    }
    async fn capabilities(&self) -> BackendCapabilities;
    async fn chat_stream_boxed(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        cancel: CancellationToken,
        on_chunk: ChunkCallback,
    ) -> Result<CompletionResult, BackendError>;
    async fn fetch_telemetry(&self) -> NineCoreTelemetry;
    async fn switch_profile(&self, profile: &str, ctx: Option<u32>) -> Result<Value>;
    async fn available_profiles(&self) -> Result<Vec<String>>;
}

/// Cooldown + hysteresis guard preventing rapid profile thrashing on dual-GPU NINE-Core.
#[derive(Debug, Clone)]
pub struct InferencePolicy {
    pub auto_profile_switch: bool,
    pub cooldown_secs: u64,
    pub long_context_trigger_tokens: usize,
    pub fast_decode_max_tokens: usize,
    last_switch: Option<Instant>,
}

impl Default for InferencePolicy {
    fn default() -> Self {
        Self {
            auto_profile_switch: false, // explicit opt-in so user's chosen profile isn't overridden unexpectedly
            cooldown_secs: 120,
            long_context_trigger_tokens: 24_576,
            fast_decode_max_tokens: 8_192,
            last_switch: None,
        }
    }
}

impl InferencePolicy {
    /// Evaluates whether switching profile is recommended based on real telemetry & prompt size,
    /// applying hysteresis + cooldown so profiles never flap back and forth.
    pub fn recommend_profile(
        &mut self,
        telemetry: &NineCoreTelemetry,
        estimated_prompt_tokens: usize,
    ) -> Option<&'static str> {
        if !self.auto_profile_switch || !telemetry.connected || telemetry.state != "ready" {
            return None;
        }
        if let Some(prev) = self.last_switch {
            if prev.elapsed() < Duration::from_secs(self.cooldown_secs) {
                return None;
            }
        }
        let active_ctx = telemetry.ctx as usize;
        if active_ctx > 0 && estimated_prompt_tokens > (active_ctx * 85 / 100) {
            if telemetry.profile != "LONG_CONTEXT" {
                self.last_switch = Some(Instant::now());
                return Some("LONG_CONTEXT");
            }
        } else if estimated_prompt_tokens >= self.long_context_trigger_tokens
            && telemetry.profile != "LONG_CONTEXT"
            && (active_ctx == 0 || active_ctx < 65_536)
        {
            self.last_switch = Some(Instant::now());
            return Some("LONG_CONTEXT");
        } else if estimated_prompt_tokens <= self.fast_decode_max_tokens
            && telemetry.profile == "LONG_CONTEXT"
            && telemetry.rolling_decode_tps > 0.0
            && telemetry.rolling_decode_tps < 35.0
        {
            self.last_switch = Some(Instant::now());
            return Some("BALANCED");
        }
        None
    }
}

/// Verified auxiliary inference capabilities reported by `GET /nine/capabilities`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CoreAuxCapabilities {
    pub connected: bool,
    pub vision_active: bool,
    pub vision_mmproj_on_disk: bool,
    pub embeddings_available: bool,
    pub embeddings_model: Option<String>,
    pub embeddings_dim: Option<usize>,
    pub embeddings_device: Option<String>,
    pub embeddings_multilingual: bool,
    pub rerank_available: bool,
    pub rerank_mode: String,
    pub tokenize_exact_available: bool,
    pub auxiliary_priority_policy: String,
    /// LLM state from `/nine/capabilities` (None when not reported / unreachable).
    pub llm_state: Option<String>,
    pub llm_active_model: Option<String>,
    pub llm_active_ctx: Option<usize>,
    pub llm_active_profile: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbedResponse {
    pub embeddings: Vec<Vec<f32>>,
    pub model: String,
    pub dim: usize,
    pub backend: String,
    pub device: String,
    pub multilingual: bool,
    pub latency_ms: f64,
    pub cached_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RerankResultItem {
    pub index: usize,
    pub score: f32,
    pub lexical_score: f32,
    pub dense_score: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RerankResponse {
    pub results: Vec<RerankResultItem>,
    pub method: String,
    pub cross_encoder_loaded: bool,
    pub latency_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenizeResponse {
    pub count: usize,
    pub is_estimated: bool,
    pub source: String,
}

#[derive(Clone)]
pub struct LlmClient {
    http: Client,
    pub config: ClientConfig,
    /// Cached real NINE-Core context window discovered via `/nine/status`.
    discovered_ctx: Arc<Mutex<Option<usize>>>,
}

impl LlmClient {
    fn scoped_effort(&self, effort: &str) -> Result<Self, BackendError> {
        if !matches!(
            effort,
            "default" | "none" | "off" | "low" | "medium" | "high" | "xhigh"
        ) {
            return Err(BackendError::Unsupported("invalid reasoning effort".into()));
        }
        let mut client = self.clone();
        client.config.reasoning_effort = effort.into();
        Ok(client)
    }

    pub fn new(config: ClientConfig) -> Result<Self> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(600))
            .build()?;
        Ok(Self {
            http,
            config,
            discovered_ctx: Arc::new(Mutex::new(None)),
        })
    }

    pub fn effective_context_limit(&self) -> usize {
        self.discovered_ctx
            .lock()
            .ok()
            .and_then(|g| *g)
            .unwrap_or(self.config.default_context_limit)
    }

    /// Streams `/v1/chat/completions` with OpenAI tool definitions and cancellation support.
    pub async fn chat_stream<F>(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        on_chunk: F,
    ) -> Result<CompletionResult>
    where
        F: FnMut(StreamChunk),
    {
        self.chat_stream_cancellable(messages, tools, CancellationToken::new(), on_chunk)
            .await
            .map_err(|e| anyhow!("{e}"))
    }

    fn chat_body(&self, wire_messages: Vec<Value>) -> Value {
        let mut body = json!({
            "model": self.config.model,
            "messages": wire_messages,
            "temperature": self.config.temperature,
            "max_tokens": self.config.max_tokens,
            "stream": true,
            "stream_options": { "include_usage": true },
            "chat_template_kwargs": { "reasoning_effort": self.config.reasoning_effort },
        });
        if let Some(p) = self.config.top_p {
            body["top_p"] = json!(p);
        }
        if let Some(k) = self.config.top_k {
            body["top_k"] = json!(k);
        }
        if let Some(m) = self.config.min_p {
            body["min_p"] = json!(m);
        }
        body
    }

    pub async fn chat_stream_cancellable<F>(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        cancel: CancellationToken,
        mut on_chunk: F,
    ) -> Result<CompletionResult, BackendError>
    where
        F: FnMut(StreamChunk),
    {
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }

        let url = format!(
            "{}/chat/completions",
            self.config.api_base.trim_end_matches('/')
        );

        let wire_messages: Vec<Value> = messages
            .iter()
            .map(|m| {
                let mut obj = serde_json::Map::new();
                obj.insert("role".into(), json!(m.role));
                if let Some(imgs) = &m.image_urls {
                    if !imgs.is_empty() {
                        let mut parts = vec![json!({
                            "type": "text",
                            "text": m.content.as_deref().unwrap_or("")
                        })];
                        for url in imgs {
                            parts.push(json!({
                                "type": "image_url",
                                "image_url": { "url": url }
                            }));
                        }
                        obj.insert("content".into(), Value::Array(parts));
                    } else {
                        obj.insert("content".into(), json!(m.content.as_deref().unwrap_or("")));
                    }
                } else if let Some(c) = &m.content {
                    obj.insert("content".into(), json!(c));
                } else {
                    obj.insert("content".into(), json!(""));
                }
                if let Some(tc) = &m.tool_calls {
                    if !tc.is_empty() {
                        obj.insert("tool_calls".into(), json!(tc));
                    }
                }
                if let Some(id) = &m.tool_call_id {
                    obj.insert("tool_call_id".into(), json!(id));
                }
                if let Some(n) = &m.name {
                    obj.insert("name".into(), json!(n));
                }
                Value::Object(obj)
            })
            .collect();

        let mut body = self.chat_body(wire_messages);
        if !tools.is_empty() {
            body["tools"] = json!(tools);
            body["tool_choice"] = json!("auto");
        }

        let t0 = Instant::now();
        let send_fut = self
            .http
            .post(&url)
            .bearer_auth(&self.config.api_key)
            .json(&body)
            .send();

        let resp = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(BackendError::Cancelled),
            res = send_fut => res.map_err(|e| BackendError::Unreachable(format!("Failed to reach {url}: {e}")))?,
        };

        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let txt = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(BackendError::Cancelled),
                body = resp.text() => body.unwrap_or_default(),
            };
            return Err(BackendError::Http { status, body: txt });
        }

        let mut stream = resp.bytes_stream();
        let mut raw_buf: Vec<u8> = Vec::new();
        let mut content = String::new();
        let mut reasoning = String::new();
        let mut ttft_ms: Option<f64> = None;
        let mut finish_reason: Option<String> = None;
        let mut done_seen = false;
        let mut timings = TurnTimings::default();

        #[derive(Default)]
        struct PendingCall {
            id: String,
            name: String,
            arguments: String,
        }
        let mut pending_calls: BTreeMap<usize, PendingCall> = BTreeMap::new();

        loop {
            let next_item = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    debug!("chat_stream aborted via cancellation token");
                    return Err(BackendError::Cancelled);
                }
                item = stream.next() => item,
            };
            let Some(item) = next_item else {
                break;
            };
            let bytes = item.map_err(|e| BackendError::Stream(e.to_string()))?;
            raw_buf.extend_from_slice(&bytes);
            while let Some(pos) = raw_buf.iter().position(|&b| b == b'\n') {
                // A single read can contain several events. The previous callback
                // may have cancelled the request before the next network poll.
                if cancel.is_cancelled() {
                    return Err(BackendError::Cancelled);
                }
                let mut line_bytes: Vec<u8> = raw_buf.drain(..=pos).collect();
                if line_bytes.ends_with(b"\n") {
                    line_bytes.pop();
                }
                if line_bytes.ends_with(b"\r") {
                    line_bytes.pop();
                }
                let line = String::from_utf8_lossy(&line_bytes);
                let line = line.trim();
                if !line.starts_with("data:") {
                    continue;
                }
                let data = line[5..].trim();
                if data.is_empty() {
                    continue;
                }
                if data == "[DONE]" {
                    done_seen = true;
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(data) else {
                    warn!(payload = %data.chars().take(160).collect::<String>(), "ignoring malformed SSE JSON payload");
                    continue;
                };

                // NEVER silently swallow in-stream SSE error events (e.g. llama-server HTTP 500 peg-native error!)
                if let Some(err_val) = val.get("error").filter(|v| !v.is_null()) {
                    let code = err_val
                        .get("code")
                        .and_then(|v| v.as_u64())
                        .map(|c| c as u16);
                    let message = err_val
                        .get("message")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .unwrap_or_else(|| err_val.to_string());
                    warn!(code = ?code, error = %message, rlen = reasoning.len(), clen = content.len(), "upstream SSE error event");
                    return Err(BackendError::Protocol { code, message });
                }

                if let Some(t) = val.get("timings").filter(|v| v.is_object()) {
                    timings.timings_present = true;
                    timings.prompt_n = t
                        .get("prompt_n")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(timings.prompt_n);
                    timings.predicted_n = t
                        .get("predicted_n")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(timings.predicted_n);
                    timings.prompt_per_second = t
                        .get("prompt_per_second")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(timings.prompt_per_second);
                    timings.predicted_per_second = t
                        .get("predicted_per_second")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(timings.predicted_per_second);
                    timings.draft_n = t
                        .get("draft_n")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(timings.draft_n);
                    timings.draft_n_accepted = t
                        .get("draft_n_accepted")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(timings.draft_n_accepted);
                }

                // Also capture standard OpenAI `usage` counts when llama.cpp `timings` isn't present
                if let Some(u) = val.get("usage") {
                    if timings.prompt_n == 0 {
                        timings.prompt_n =
                            u.get("prompt_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
                    }
                    if timings.predicted_n == 0 {
                        timings.predicted_n = u
                            .get("completion_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                    }
                }

                if let Some(choice0) = val.pointer("/choices/0") {
                    if let Some(fin) = choice0.get("finish_reason").and_then(|v| v.as_str()) {
                        if !fin.is_empty() {
                            finish_reason = Some(fin.to_string());
                        }
                    }
                    if let Some(delta) = choice0.get("delta") {
                        if let Some(r) = delta.get("reasoning_content").and_then(|v| v.as_str()) {
                            if !r.is_empty() {
                                if ttft_ms.is_none() {
                                    ttft_ms = Some(t0.elapsed().as_secs_f64() * 1000.0);
                                }
                                reasoning.push_str(r);
                                on_chunk(StreamChunk::Reasoning(r.to_string()));
                                if cancel.is_cancelled() {
                                    return Err(BackendError::Cancelled);
                                }
                            }
                        }
                        if let Some(c) = delta.get("content").and_then(|v| v.as_str()) {
                            if !c.is_empty() {
                                if ttft_ms.is_none() {
                                    ttft_ms = Some(t0.elapsed().as_secs_f64() * 1000.0);
                                }
                                content.push_str(c);
                                on_chunk(StreamChunk::Content(c.to_string()));
                            }
                        }
                        if let Some(tcs) = delta.get("tool_calls").and_then(|v| v.as_array()) {
                            for tc in tcs {
                                let idx =
                                    tc.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                                let entry = pending_calls.entry(idx).or_default();
                                if let Some(id) = tc.get("id").and_then(|v| v.as_str()) {
                                    if !id.is_empty() {
                                        entry.id = id.to_string();
                                    }
                                }
                                if let Some(fn_obj) = tc.get("function") {
                                    if let Some(n) = fn_obj.get("name").and_then(|v| v.as_str()) {
                                        entry.name.push_str(n);
                                    }
                                    if let Some(a) =
                                        fn_obj.get("arguments").and_then(|v| v.as_str())
                                    {
                                        entry.arguments.push_str(a);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // Flush any trailing line without terminating newline (e.g. abrupt EOF with error JSON)
        if !raw_buf.is_empty() {
            let line = String::from_utf8_lossy(&raw_buf);
            let line = line.trim();
            if let Some(rest) = line.strip_prefix("data:") {
                let data = rest.trim();
                if data == "[DONE]" {
                    done_seen = true;
                } else if let Ok(val) = serde_json::from_str::<Value>(data) {
                    if let Some(err_val) = val.get("error").filter(|v| !v.is_null()) {
                        let code = err_val
                            .get("code")
                            .and_then(|v| v.as_u64())
                            .map(|c| c as u16);
                        let message = err_val
                            .get("message")
                            .and_then(|v| v.as_str())
                            .map(str::to_string)
                            .unwrap_or_else(|| err_val.to_string());
                        return Err(BackendError::Protocol { code, message });
                    }
                }
            }
        }

        timings.total_ms = t0.elapsed().as_secs_f64() * 1000.0;
        timings.ttft_ms = ttft_ms.unwrap_or(timings.total_ms);
        timings.finish_reason = finish_reason.clone();

        // Detect abrupt/truncated SSE stream without terminal marker
        if !done_seen && finish_reason.is_none() {
            return Err(BackendError::IncompleteStream {
                reason: "SSE stream closed without [DONE] or finish_reason".into(),
                finish_reason: None,
                partial_reasoning: reasoning,
                partial_content: content,
            });
        }

        let mut incomplete_tool_calls = false;
        let mut tool_calls: Vec<ToolCall> = Vec::new();
        for p in pending_calls.into_values() {
            if p.name.trim().is_empty() {
                incomplete_tool_calls = true;
                continue;
            }
            let args = if p.arguments.trim().is_empty() {
                "{}".to_string()
            } else {
                p.arguments
            };
            if serde_json::from_str::<Value>(&args).is_err() {
                incomplete_tool_calls = true;
            }
            tool_calls.push(ToolCall {
                id: if p.id.is_empty() {
                    format!("call_{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
                } else {
                    p.id
                },
                kind: "function".to_string(),
                function: ToolCallFunction {
                    name: p.name.trim().to_string(),
                    arguments: args,
                },
            });
        }
        if finish_reason.as_deref() == Some("length") && !tool_calls.is_empty() {
            incomplete_tool_calls = true;
        }

        if tool_calls.is_empty() && content.contains("<tool_call>") {
            let parsed = parse_fallback_xml_tool_calls(&content);
            if !parsed.is_empty() {
                tool_calls = parsed;
            }
        }
        let unparsed_tool_markup = tool_calls.is_empty()
            && (content.contains("<atem:function_calls>")
                || content.contains("<atem:invoke")
                || content.contains("<tool_call>")
                || content.contains("<|start|>assistant to="));

        Ok(CompletionResult {
            content,
            reasoning,
            tool_calls,
            timings,
            finish_reason,
            done_seen,
            incomplete_tool_calls,
            unparsed_tool_markup,
        })
    }

    /// Queries NINE-Core's real `/nine/status` and `/nine/metrics` endpoints.
    pub async fn fetch_nine_core_telemetry(&self) -> NineCoreTelemetry {
        let base = self.config.nine_core_base.trim_end_matches('/');
        let st_url = format!("{base}/nine/status");
        let met_url = format!("{base}/nine/metrics");

        let mut out = NineCoreTelemetry::default();
        let Ok(st_resp) = self
            .http
            .get(&st_url)
            .timeout(Duration::from_secs(2))
            .send()
            .await
        else {
            return out;
        };
        if !st_resp.status().is_success() {
            return out;
        }
        let Ok(st) = st_resp.json::<Value>().await else {
            return out;
        };

        out.connected = true;
        out.state = st
            .get("state")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        if let Some(cfg) = st.get("active_config") {
            out.profile = cfg
                .get("profile")
                .and_then(|v| v.as_str())
                .unwrap_or("-")
                .to_string();
            out.model_name = cfg
                .get("model_name")
                .and_then(|v| v.as_str())
                .unwrap_or("-")
                .to_string();
            out.active_model_path = cfg
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            out.split_mode = cfg
                .get("split_mode")
                .and_then(|v| v.as_str())
                .unwrap_or("-")
                .to_string();
            out.ctx = cfg.get("ctx").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            if out.ctx > 0 {
                if let Ok(mut g) = self.discovered_ctx.lock() {
                    *g = Some(out.ctx as usize);
                }
            }
            out.kv_global = cfg
                .get("kv_global")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            out.kv_swa = cfg
                .get("kv_swa")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            out.use_dflash = cfg
                .get("use_dflash")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            out.draft_n_max = cfg.get("draft_n_max").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        }
        if let Some(gpus) = st.get("gpus").and_then(|v| v.as_array()) {
            if let Some(g0) = gpus.first() {
                out.gpu0_vram_used_mib = g0
                    .get("vram_used_mib")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                out.gpu0_vram_total_mib = g0
                    .get("vram_total_mib")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                out.gpu0_util_pct = g0.get("util_pct").and_then(|v| v.as_f64()).unwrap_or(0.0);
                out.gpu0_temp_c = g0.get("temp_c").and_then(|v| v.as_f64()).unwrap_or(0.0);
            }
            if let Some(g1) = gpus.get(1) {
                out.gpu1_vram_used_mib = g1
                    .get("vram_used_mib")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                out.gpu1_vram_total_mib = g1
                    .get("vram_total_mib")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                out.gpu1_util_pct = g1.get("util_pct").and_then(|v| v.as_f64()).unwrap_or(0.0);
                out.gpu1_temp_c = g1.get("temp_c").and_then(|v| v.as_f64()).unwrap_or(0.0);
            }
        }
        if let Ok(m_resp) = self
            .http
            .get(&met_url)
            .timeout(Duration::from_secs(2))
            .send()
            .await
        {
            if let Ok(m) = m_resp.json::<Value>().await {
                out.rolling_decode_tps = m
                    .get("rolling_avg_decode_tps")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                out.rolling_prefill_tps = m
                    .get("rolling_avg_prefill_tps")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                out.rolling_ttft_ms = m
                    .get("rolling_avg_ttft_ms")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                out.rolling_draft_acceptance =
                    m.get("rolling_draft_acceptance").and_then(|v| v.as_f64());
                out.dflash_advice = m
                    .get("dflash_controller_advice")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
            }
        }
        out
    }

    /// Queries NINE-Core's real `/nine/profiles` endpoint.
    pub async fn fetch_nine_core_profiles(&self) -> Result<Vec<String>> {
        let base = self.config.nine_core_base.trim_end_matches('/');
        let url = format!("{base}/nine/profiles");
        let resp = self
            .http
            .get(&url)
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .with_context(|| format!("Failed to reach {url}"))?;
        let val = resp.json::<Value>().await?;
        let mut names: Vec<String> = val
            .get("profiles")
            .and_then(|p| p.as_object())
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        names.sort();
        Ok(names)
    }

    /// Switches NINE-Core's active profile via `POST /nine/load` while preserving the currently
    /// loaded `model` path (prevents NINE-Core from reverting to `DEFAULT_MODEL`).
    pub async fn switch_nine_core_profile(&self, profile: &str, ctx: Option<u32>) -> Result<Value> {
        let base = self.config.nine_core_base.trim_end_matches('/');
        let url = format!("{base}/nine/load");
        let current = self.fetch_nine_core_telemetry().await;
        let mut payload = json!({ "profile": profile });
        if !current.active_model_path.is_empty() {
            payload["model"] = json!(current.active_model_path);
        }
        if let Some(c) = ctx {
            payload["ctx"] = json!(c);
        }
        info!(profile, preserved_model = %current.active_model_path, "switching NINE-Core profile");
        let resp = self
            .http
            .post(&url)
            .json(&payload)
            .timeout(Duration::from_secs(260)) // > NINE-Core server's 240s sync load wait
            .send()
            .await?;
        let status = resp.status();
        let val = resp.json::<Value>().await?;
        if !status.is_success() {
            warn!(profile, status = %status, "NINE-Core profile switch failed");
            return Err(anyhow!("NINE-Core profile switch failed ({status}): {val}"));
        }
        Ok(val)
    }

    /// Queries NINE-Core's verified `/nine/capabilities` endpoint.
    pub async fn fetch_core_capabilities(&self) -> CoreAuxCapabilities {
        let base = self.config.nine_core_base.trim_end_matches('/');
        let url = format!("{base}/nine/capabilities");
        let Ok(resp) = self
            .http
            .get(&url)
            .timeout(Duration::from_secs(3))
            .send()
            .await
        else {
            return CoreAuxCapabilities::default();
        };
        if !resp.status().is_success() {
            return CoreAuxCapabilities::default();
        }
        let Ok(v) = resp.json::<Value>().await else {
            return CoreAuxCapabilities::default();
        };
        CoreAuxCapabilities {
            connected: true,
            vision_active: v
                .pointer("/vision/supported_active")
                .and_then(|x| x.as_bool())
                .unwrap_or(false),
            vision_mmproj_on_disk: v
                .pointer("/vision/mmproj_available_on_disk")
                .and_then(|x| x.as_bool())
                .unwrap_or(false),
            embeddings_available: v
                .pointer("/embeddings/available")
                .and_then(|x| x.as_bool())
                .unwrap_or(false),
            embeddings_model: v
                .pointer("/embeddings/model")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string()),
            embeddings_dim: v
                .pointer("/embeddings/dim")
                .and_then(|x| x.as_u64())
                .map(|n| n as usize),
            embeddings_device: v
                .pointer("/embeddings/info/device")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string()),
            embeddings_multilingual: v
                .pointer("/embeddings/multilingual")
                .and_then(|x| x.as_bool())
                .unwrap_or(false),
            rerank_available: v
                .pointer("/rerank/available")
                .and_then(|x| x.as_bool())
                .unwrap_or(false),
            rerank_mode: v
                .pointer("/rerank/mode")
                .and_then(|x| x.as_str())
                .unwrap_or("none")
                .to_string(),
            tokenize_exact_available: v
                .pointer("/tokenize/exact_available")
                .and_then(|x| x.as_bool())
                .unwrap_or(false),
            auxiliary_priority_policy: v
                .get("auxiliary_priority_policy")
                .and_then(|x| x.as_str())
                .unwrap_or("unknown")
                .to_string(),
            llm_state: v
                .pointer("/llm/state")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string()),
            llm_active_model: v
                .pointer("/llm/active_model")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string()),
            llm_active_ctx: v
                .pointer("/llm/active_ctx")
                .and_then(|x| x.as_u64())
                .map(|n| n as usize),
            llm_active_profile: v
                .pointer("/llm/active_profile")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string()),
        }
    }

    /// Calls `POST /nine/embeddings` on NINE-Core (OpenVINO NPU/CPU auxiliary worker).
    // (llm_* fields populated in fetch_core_capabilities below)
    pub async fn embed_texts(&self, texts: &[String]) -> Result<EmbedResponse> {
        let base = self.config.nine_core_base.trim_end_matches('/');
        let url = format!("{base}/nine/embeddings");
        let resp = self
            .http
            .post(&url)
            .json(&json!({ "input": texts, "use_cache": true }))
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .with_context(|| format!("Failed to reach {url}"))?;
        let status = resp.status();
        let val = resp.json::<Value>().await?;
        if !status.is_success() {
            return Err(anyhow!("NINE-Core embeddings failed ({status}): {val}"));
        }
        let mut embeddings = Vec::new();
        if let Some(arr) = val.get("data").and_then(|d| d.as_array()) {
            for item in arr {
                let vec: Vec<f32> = item
                    .get("embedding")
                    .and_then(|e| e.as_array())
                    .map(|nums| {
                        nums.iter()
                            .filter_map(|n| n.as_f64().map(|f| f as f32))
                            .collect()
                    })
                    .unwrap_or_default();
                embeddings.push(vec);
            }
        }
        Ok(EmbedResponse {
            embeddings,
            model: val
                .get("model")
                .and_then(|x| x.as_str())
                .unwrap_or("unknown")
                .to_string(),
            dim: val.get("dim").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
            backend: val
                .get("backend")
                .and_then(|x| x.as_str())
                .unwrap_or("unknown")
                .to_string(),
            device: val
                .get("device")
                .and_then(|x| x.as_str())
                .unwrap_or("unknown")
                .to_string(),
            multilingual: val
                .get("multilingual")
                .and_then(|x| x.as_bool())
                .unwrap_or(false),
            latency_ms: val
                .get("latency_ms")
                .and_then(|x| x.as_f64())
                .unwrap_or(0.0),
            cached_count: val
                .get("cached_count")
                .and_then(|x| x.as_u64())
                .unwrap_or(0) as usize,
        })
    }

    /// Calls `POST /nine/rerank` on NINE-Core.
    pub async fn rerank_texts(
        &self,
        query: &str,
        documents: &[String],
        top_n: usize,
    ) -> Result<RerankResponse> {
        let base = self.config.nine_core_base.trim_end_matches('/');
        let url = format!("{base}/nine/rerank");
        let resp = self
            .http
            .post(&url)
            .json(&json!({
                "query": query,
                "documents": documents,
                "top_n": top_n,
                "use_dense": true
            }))
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .with_context(|| format!("Failed to reach {url}"))?;
        let status = resp.status();
        let val = resp.json::<Value>().await?;
        if !status.is_success() {
            return Err(anyhow!("NINE-Core rerank failed ({status}): {val}"));
        }
        let results = val
            .get("results")
            .and_then(|r| r.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|it| RerankResultItem {
                        index: it.get("index").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
                        score: it.get("score").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32,
                        lexical_score: it
                            .get("lexical_score")
                            .and_then(|x| x.as_f64())
                            .unwrap_or(0.0) as f32,
                        dense_score: it
                            .get("dense_score")
                            .and_then(|x| x.as_f64())
                            .map(|f| f as f32),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(RerankResponse {
            results,
            method: val
                .get("method")
                .and_then(|x| x.as_str())
                .unwrap_or("lexical_only")
                .to_string(),
            cross_encoder_loaded: val
                .get("cross_encoder_loaded")
                .and_then(|x| x.as_bool())
                .unwrap_or(false),
            latency_ms: val
                .get("latency_ms")
                .and_then(|x| x.as_f64())
                .unwrap_or(0.0),
        })
    }

    /// Calls `POST /nine/tokenize` on NINE-Core (exact when engine ready, else conservative estimate).
    pub async fn tokenize_count(&self, text: &str) -> Result<TokenizeResponse> {
        let base = self.config.nine_core_base.trim_end_matches('/');
        let url = format!("{base}/nine/tokenize");
        let resp = self
            .http
            .post(&url)
            .json(&json!({ "text": text }))
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .with_context(|| format!("Failed to reach {url}"))?;
        let status = resp.status();
        let val = resp.json::<Value>().await?;
        if !status.is_success() {
            return Err(anyhow!("NINE-Core tokenize failed ({status}): {val}"));
        }
        Ok(TokenizeResponse {
            count: val.get("count").and_then(|x| x.as_u64()).unwrap_or(0) as usize,
            is_estimated: val
                .get("is_estimated")
                .and_then(|x| x.as_bool())
                .unwrap_or(true),
            source: val
                .get("source")
                .and_then(|x| x.as_str())
                .unwrap_or("unknown")
                .to_string(),
        })
    }
}

/// Native Project NINE-Core backend implementation (falls back gracefully when management APIs are absent).
#[derive(Clone)]
pub struct NineCoreBackend {
    pub client: LlmClient,
}

impl NineCoreBackend {
    pub fn new(client: LlmClient) -> Self {
        Self { client }
    }
}

#[async_trait]
impl InferenceBackend for NineCoreBackend {
    fn with_effort(&self, effort: &str) -> Result<Arc<dyn InferenceBackend>, BackendError> {
        Ok(Arc::new(Self::new(self.client.scoped_effort(effort)?)))
    }

    fn backend_name(&self) -> &str {
        "nine-core"
    }

    async fn capabilities(&self) -> BackendCapabilities {
        let tel = self.client.fetch_nine_core_telemetry().await;
        let aux = self.client.fetch_core_capabilities().await;
        if tel.connected {
            BackendCapabilities {
                backend_name: "nine-core".to_string(),
                supports_streaming: true,
                supports_tool_calling: true,
                supports_dflash: tel.use_dflash,
                supports_prefix_cache: true,
                supports_profile_switching: true,
                supports_telemetry: true,
                supports_vision: aux.vision_active,
                supports_embeddings: aux.embeddings_available,
                supports_rerank: aux.rerank_available,
                supports_tokenize: aux.tokenize_exact_available,
                max_context_tokens: if tel.ctx > 0 {
                    tel.ctx as usize
                } else {
                    self.client.effective_context_limit()
                },
                max_concurrent_requests: 1, // NINE-Core launches llama-server with --parallel 1
            }
        } else {
            BackendCapabilities {
                backend_name: "openai-compatible".to_string(),
                max_context_tokens: self.client.effective_context_limit(),
                ..Default::default()
            }
        }
    }

    async fn chat_stream_boxed(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        cancel: CancellationToken,
        on_chunk: ChunkCallback,
    ) -> Result<CompletionResult, BackendError> {
        self.client
            .chat_stream_cancellable(messages, tools, cancel, on_chunk)
            .await
    }

    async fn fetch_telemetry(&self) -> NineCoreTelemetry {
        self.client.fetch_nine_core_telemetry().await
    }

    async fn switch_profile(&self, profile: &str, ctx: Option<u32>) -> Result<Value> {
        self.client.switch_nine_core_profile(profile, ctx).await
    }

    async fn available_profiles(&self) -> Result<Vec<String>> {
        self.client.fetch_nine_core_profiles().await
    }
}

/// Pure OpenAI-compatible backend (LM Studio, vLLM, OpenAI, etc.) without NINE-Core endpoints.
#[derive(Clone)]
pub struct OpenAICompatibleBackend {
    pub client: LlmClient,
}

impl OpenAICompatibleBackend {
    pub fn new(client: LlmClient) -> Self {
        Self { client }
    }
}

#[async_trait]
impl InferenceBackend for OpenAICompatibleBackend {
    fn with_effort(&self, effort: &str) -> Result<Arc<dyn InferenceBackend>, BackendError> {
        Ok(Arc::new(Self::new(self.client.scoped_effort(effort)?)))
    }

    fn backend_name(&self) -> &str {
        "openai-compatible"
    }

    async fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            backend_name: "openai-compatible".to_string(),
            max_context_tokens: self.client.effective_context_limit(),
            ..Default::default()
        }
    }

    async fn chat_stream_boxed(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        cancel: CancellationToken,
        on_chunk: ChunkCallback,
    ) -> Result<CompletionResult, BackendError> {
        self.client
            .chat_stream_cancellable(messages, tools, cancel, on_chunk)
            .await
    }

    async fn fetch_telemetry(&self) -> NineCoreTelemetry {
        NineCoreTelemetry::default()
    }

    async fn switch_profile(&self, _profile: &str, _ctx: Option<u32>) -> Result<Value> {
        Err(anyhow!(
            "Profile switching is only supported by Project NINE-Core backend"
        ))
    }

    async fn available_profiles(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
}

/// Scripted step for deterministic `MockInferenceBackend` testing & benchmarking.
#[derive(Debug, Clone, Default)]
pub struct MockTurnStep {
    pub chunks: Vec<String>,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub delay_per_chunk_ms: u64,
    pub fail_with: Option<String>,
    pub protocol_error: Option<String>,
    pub incomplete_stream_error: Option<String>,
    pub finish_reason: Option<String>,
    pub incomplete_tool_calls: bool,
    pub unparsed_tool_markup: bool,
    pub timings_present: Option<bool>,
}

impl MockTurnStep {
    pub fn text(content: impl Into<String>) -> Self {
        Self {
            chunks: vec![content.into()],
            finish_reason: Some("stop".into()),
            timings_present: Some(true),
            ..Default::default()
        }
    }

    pub fn tool_call(
        id: impl Into<String>,
        name: impl Into<String>,
        args: impl Into<String>,
    ) -> Self {
        Self {
            tool_calls: vec![ToolCall {
                id: id.into(),
                kind: "function".to_string(),
                function: ToolCallFunction {
                    name: name.into(),
                    arguments: args.into(),
                },
            }],
            finish_reason: Some("tool_calls".into()),
            timings_present: Some(true),
            ..Default::default()
        }
    }

    pub fn reasoning_only(reasoning: impl Into<String>) -> Self {
        Self {
            reasoning: reasoning.into(),
            finish_reason: Some("stop".into()),
            timings_present: Some(true),
            ..Default::default()
        }
    }
}

/// Recorded invocation seen by `MockInferenceBackend` (useful for asserting tool counts & session prompts).
#[derive(Debug, Clone)]
pub struct MockRecordedCall {
    pub messages: Vec<ChatMessage>,
    pub tool_names: Vec<String>,
}

/// Deterministic, cancellation-aware mock LLM backend for concurrency, failover & benchmark tests.
#[derive(Clone, Default)]
pub struct MockInferenceBackend {
    queue: Arc<Mutex<VecDeque<MockTurnStep>>>,
    recorded: Arc<Mutex<Vec<MockRecordedCall>>>,
    default_reply: Arc<Mutex<Option<String>>>,
}

impl MockInferenceBackend {
    pub fn new(steps: Vec<MockTurnStep>) -> Self {
        Self {
            queue: Arc::new(Mutex::new(steps.into())),
            recorded: Arc::new(Mutex::new(Vec::new())),
            default_reply: Arc::new(Mutex::new(None)),
        }
    }

    pub fn echo_mode() -> Self {
        let m = Self::default();
        if let Ok(mut g) = m.default_reply.lock() {
            *g = Some("ECHO".to_string());
        }
        m
    }

    pub fn push_step(&self, step: MockTurnStep) {
        if let Ok(mut q) = self.queue.lock() {
            q.push_back(step);
        }
    }

    pub fn recorded_calls(&self) -> Vec<MockRecordedCall> {
        self.recorded.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// Count without cloning every recorded call (polling this in a loop
    /// previously cloned full message histories on every iteration).
    pub fn recorded_call_count(&self) -> usize {
        self.recorded.lock().map(|g| g.len()).unwrap_or(0)
    }
}

#[async_trait]
impl InferenceBackend for MockInferenceBackend {
    fn backend_name(&self) -> &str {
        "mock"
    }

    async fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            backend_name: "mock".to_string(),
            supports_streaming: true,
            supports_tool_calling: true,
            max_context_tokens: 16_384,
            max_concurrent_requests: 16,
            ..Default::default()
        }
    }

    async fn chat_stream_boxed(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        cancel: CancellationToken,
        mut on_chunk: ChunkCallback,
    ) -> Result<CompletionResult, BackendError> {
        let t0 = Instant::now();
        if let Ok(mut rec) = self.recorded.lock() {
            // Hard cap: a runaway caller must not grow this without bound.
            if rec.len() >= 1024 {
                rec.drain(..512);
            }
            rec.push(MockRecordedCall {
                messages: messages.to_vec(),
                tool_names: tools.iter().map(|t| t.function.name.clone()).collect(),
            });
        }

        let step = self
            .queue
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front())
            .unwrap_or_else(|| {
                let last_user = messages
                    .iter()
                    .rev()
                    .find(|m| m.role == nine_protocol::Role::User)
                    .and_then(|m| m.content.clone())
                    .unwrap_or_default();
                let mode = self.default_reply.lock().ok().and_then(|g| g.clone());
                if mode.as_deref() == Some("ECHO") {
                    MockTurnStep::text(format!("echo:{last_user}"))
                } else {
                    MockTurnStep::text("ok")
                }
            });

        if let Some(err) = step.fail_with {
            return Err(BackendError::Http {
                status: 503,
                body: err,
            });
        }
        if let Some(msg) = step.protocol_error {
            return Err(BackendError::Protocol {
                code: Some(500),
                message: msg,
            });
        }
        if let Some(reason) = step.incomplete_stream_error {
            if !step.reasoning.is_empty() {
                on_chunk(StreamChunk::Reasoning(step.reasoning.clone()));
            }
            let partial_content: String = step.chunks.join("");
            if !partial_content.is_empty() {
                on_chunk(StreamChunk::Content(partial_content.clone()));
            }
            return Err(BackendError::IncompleteStream {
                reason,
                finish_reason: step.finish_reason,
                partial_reasoning: step.reasoning,
                partial_content,
            });
        }

        if !step.reasoning.is_empty() {
            on_chunk(StreamChunk::Reasoning(step.reasoning.clone()));
        }

        let mut full = String::new();
        for chunk in step.chunks {
            if step.delay_per_chunk_ms > 0 {
                tokio::select! {
                    _ = cancel.cancelled() => return Err(BackendError::Cancelled),
                    _ = tokio::time::sleep(Duration::from_millis(step.delay_per_chunk_ms)) => {}
                }
            } else if cancel.is_cancelled() {
                return Err(BackendError::Cancelled);
            }
            full.push_str(&chunk);
            on_chunk(StreamChunk::Content(chunk));
        }

        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let prompt_chars: usize = messages
            .iter()
            .map(|m| m.content.as_deref().map(|s| s.len()).unwrap_or(0))
            .sum();
        let tools_chars = serde_json::to_string(tools).map(|s| s.len()).unwrap_or(0);
        let pred_n = (full.chars().count() / 3).max(1) as u64;
        let eff_finish = step.finish_reason.or_else(|| {
            Some(
                if step.tool_calls.is_empty() {
                    "stop"
                } else {
                    "tool_calls"
                }
                .to_string(),
            )
        });
        let timings_present = step.timings_present.unwrap_or(true);
        let incomplete_tc = step.incomplete_tool_calls
            || step
                .tool_calls
                .iter()
                .any(|tc| serde_json::from_str::<Value>(&tc.function.arguments).is_err())
            || (eff_finish.as_deref() == Some("length") && !step.tool_calls.is_empty());
        let unparsed_markup = step.unparsed_tool_markup
            || (step.tool_calls.is_empty()
                && (full.contains("<atem:function_calls>")
                    || full.contains("<atem:invoke")
                    || full.contains("<tool_call>")
                    || full.contains("<|start|>assistant to=")));

        Ok(CompletionResult {
            content: full,
            reasoning: step.reasoning,
            tool_calls: step.tool_calls,
            timings: TurnTimings {
                prompt_n: ((prompt_chars + tools_chars) / 3) as u64,
                predicted_n: if timings_present { pred_n } else { 0 },
                prompt_per_second: if timings_present { 10_000.0 } else { 0.0 },
                predicted_per_second: if timings_present { 500.0 } else { 0.0 },
                draft_n: 0,
                draft_n_accepted: 0,
                ttft_ms: elapsed_ms.min(5.0),
                total_ms: elapsed_ms,
                finish_reason: eff_finish.clone(),
                timings_present,
            },
            finish_reason: eff_finish,
            done_seen: true,
            incomplete_tool_calls: incomplete_tc,
            unparsed_tool_markup: unparsed_markup,
        })
    }

    async fn fetch_telemetry(&self) -> NineCoreTelemetry {
        NineCoreTelemetry {
            connected: true,
            state: "ready".into(),
            profile: "MOCK".into(),
            model_name: "mock-model".into(),
            ctx: 16_384,
            ..Default::default()
        }
    }

    async fn switch_profile(&self, profile: &str, _ctx: Option<u32>) -> Result<Value> {
        Ok(json!({ "ok": true, "profile": profile }))
    }

    async fn available_profiles(&self) -> Result<Vec<String>> {
        Ok(vec![
            "BALANCED".into(),
            "FAST_DECODE".into(),
            "LONG_CONTEXT".into(),
        ])
    }
}

#[derive(Deserialize, Serialize)]
struct XmlToolPayload {
    name: String,
    #[serde(default)]
    arguments: Value,
}

fn xml_tool_regex() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?s)<tool_call>\s*(\{.*?\})\s*</tool_call>")
            .unwrap_or_else(|_| regex::Regex::new("a^").expect("fallback regex"))
    })
}

fn parse_fallback_xml_tool_calls(text: &str) -> Vec<ToolCall> {
    let re = xml_tool_regex();
    let mut out = Vec::new();
    for cap in re.captures_iter(text) {
        if let Ok(p) = serde_json::from_str::<XmlToolPayload>(&cap[1]) {
            let args = if p.arguments.is_string() {
                p.arguments.as_str().unwrap_or("{}").to_string()
            } else if p.arguments.is_null() {
                "{}".to_string()
            } else {
                p.arguments.to_string()
            };
            out.push(ToolCall {
                id: format!("call_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
                kind: "function".to_string(),
                function: ToolCallFunction {
                    name: p.name,
                    arguments: args,
                },
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sept_ui_effort_is_request_local() {
        let original = LlmClient::new(ClientConfig::default()).unwrap();
        for effort in ["none", "off", "default", "low", "medium", "high", "xhigh"] {
            let scoped = original.scoped_effort(effort).unwrap();
            assert_eq!(
                scoped.chat_body(vec![])["chat_template_kwargs"]["reasoning_effort"],
                effort
            );
            assert_eq!(original.config.reasoning_effort, "low");
        }
        assert!(original.scoped_effort("ultra").is_err());
    }

    #[test]
    fn sampling_fields_are_opt_in() {
        let mut cfg = ClientConfig::default();
        let original = LlmClient::new(cfg.clone()).unwrap().chat_body(vec![]);
        assert!(
            original.get("top_p").is_none()
                && original.get("top_k").is_none()
                && original.get("min_p").is_none()
        );
        assert_eq!(original["temperature"], json!(0.15_f32));
        cfg.use_muse_sampling();
        cfg.reasoning_effort = "high".into();
        let body = LlmClient::new(cfg).unwrap().chat_body(vec![]);
        assert_eq!(body["temperature"], 1.0);
        assert_eq!(body["top_p"], 0.95);
        assert_eq!(body["top_k"], 64);
        assert_eq!(body["min_p"], 0.0);
        assert_eq!(body["chat_template_kwargs"]["reasoning_effort"], "high");
        assert_eq!(body["max_tokens"], original["max_tokens"]);
    }

    #[test]
    fn test_xml_fallback_tool_parser() {
        let sample = r#"Let me read that file.
<tool_call>
{"name": "read_file", "arguments": {"path": "Cargo.toml", "start_line": 1}}
</tool_call>"#;
        let calls = parse_fallback_xml_tool_calls(sample);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].function.name, "read_file");
        assert!(calls[0].function.arguments.contains("Cargo.toml"));
    }

    #[tokio::test]
    async fn test_mock_backend_cancellation_aborts_stream() {
        let mock = MockInferenceBackend::new(vec![MockTurnStep {
            chunks: vec!["a".into(), "b".into(), "c".into(), "d".into()],
            delay_per_chunk_ms: 80,
            ..Default::default()
        }]);
        let cancel = CancellationToken::new();
        let c2 = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            c2.cancel();
        });
        let res = mock
            .chat_stream_boxed(&[ChatMessage::user("hi")], &[], cancel, Box::new(|_| {}))
            .await;
        assert!(matches!(res, Err(BackendError::Cancelled)));
    }

    #[test]
    fn test_inference_policy_cooldown_prevents_flapping() {
        let mut pol = InferencePolicy {
            auto_profile_switch: true,
            cooldown_secs: 120,
            ..Default::default()
        };
        let tel = NineCoreTelemetry {
            connected: true,
            state: "ready".into(),
            profile: "BALANCED".into(),
            ctx: 16_384,
            ..Default::default()
        };
        assert_eq!(pol.recommend_profile(&tel, 15_000), Some("LONG_CONTEXT"));
        // Immediate second call blocked by cooldown
        assert_eq!(pol.recommend_profile(&tel, 15_000), None);
    }

    async fn serve_raw_sse(chunks: Vec<Vec<u8>>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 4096];
            let _ = sock.read(&mut req_buf).await;
            let header =
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
            let _ = sock.write_all(header.as_bytes()).await;
            for c in chunks {
                let _ = sock.write_all(&c).await;
                let _ = sock.flush().await;
            }
            let _ = sock.shutdown().await;
        });
        format!("http://127.0.0.1:{}/v1", addr.port())
    }

    #[tokio::test]
    async fn test_cancellation_closes_pending_http_and_error_body() {
        assert_cancel_closes_socket("", false).await;
        assert_cancel_closes_socket(
            "HTTP/1.1 503 Busy\r\nContent-Length: 999\r\n\r\npartial",
            false,
        )
        .await;
    }

    #[tokio::test]
    async fn test_cancellation_stops_buffered_sse_and_closes_socket() {
        assert_cancel_closes_socket(
            concat!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"first\",\"content\":\"late\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"later\"}}]}\n\n",
            ),
            true,
        )
        .await;
    }

    // The peer never finishes the HTTP response. Check that it actually sees
    // the disconnect while the client is still alive, not just a local error.
    async fn assert_cancel_closes_socket(response: &str, cancel_on_chunk: bool) {
        use std::io::ErrorKind::{ConnectionAborted, ConnectionReset};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = LlmClient {
            http: Client::builder().no_proxy().build().unwrap(),
            config: ClientConfig {
                api_base: format!("http://{}/v1", listener.local_addr().unwrap()),
                ..Default::default()
            },
            discovered_ctx: Arc::new(Mutex::new(None)),
        };
        let cancel = CancellationToken::new();
        let peer = async {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0; 4096];
            assert!(sock.read(&mut buf).await.unwrap() > 0);
            sock.write_all(response.as_bytes()).await.unwrap();
            if !cancel_on_chunk {
                // Let the client begin waiting for headers or the stalled body.
                tokio::time::sleep(Duration::from_millis(50)).await;
                cancel.cancel();
            }
            loop {
                match sock.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(_) => continue, // remaining request bytes
                    Err(e) if matches!(e.kind(), ConnectionReset | ConnectionAborted) => break,
                    Err(e) => panic!("unexpected socket error: {e}"),
                }
            }
        };
        let mut chunks = 0;
        let request = async {
            let result = client
                .chat_stream_cancellable(&[ChatMessage::user("hi")], &[], cancel.clone(), |_| {
                    chunks += 1;
                    cancel.cancel();
                })
                .await;
            assert!(matches!(result, Err(BackendError::Cancelled)));
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(request, peer);
        })
        .await
        .expect("cancellation must stop the client and disconnect the loopback peer");
        assert_eq!(chunks, usize::from(cancel_on_chunk));
    }

    #[tokio::test]
    async fn test_sse_error_event_not_swallowed() {
        let base = serve_raw_sse(vec![
            b"data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"think\"}}]}\n\n".to_vec(),
            b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"stub\"}}]}\n\n".to_vec(),
            b"data: {\"error\":{\"code\":500,\"message\":\"The model produced output that does not match the expected peg-native format\",\"type\":\"server_error\"}}\n\n".to_vec(),
        ])
        .await;
        let client = LlmClient::new(ClientConfig {
            api_base: base,
            ..Default::default()
        })
        .unwrap();
        let err = client
            .chat_stream_cancellable(
                &[ChatMessage::user("hi")],
                &[],
                CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            BackendError::Protocol {
                code: Some(500),
                ..
            }
        ));
        assert!(err.is_peg_format_error());
    }

    #[tokio::test]
    async fn test_sse_premature_eof_returns_incomplete_stream() {
        let base = serve_raw_sse(vec![
            b"data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"thinking...\"}}]}\n\n".to_vec(),
        ])
        .await;
        let client = LlmClient::new(ClientConfig {
            api_base: base,
            ..Default::default()
        })
        .unwrap();
        let err = client
            .chat_stream_cancellable(
                &[ChatMessage::user("hi")],
                &[],
                CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            BackendError::IncompleteStream {
                finish_reason: None,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn test_sse_split_utf8_and_broken_tool_call_and_missing_timings() {
        let ev =
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"日本語\"}}]}\n\n".as_bytes();
        let mid = ev.iter().position(|&b| b >= 0x80).unwrap() + 1;
        let base = serve_raw_sse(vec![
            ev[..mid].to_vec(),
            ev[mid..].to_vec(),
            b"data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"run_command\",\"arguments\":\"{\\\"command\\\":\\\"unclosed\"}}]}}]}\n\n".to_vec(),
            b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}]}\n\n".to_vec(),
            b"data: [DONE]\n\n".to_vec(),
        ])
        .await;
        let client = LlmClient::new(ClientConfig {
            api_base: base,
            ..Default::default()
        })
        .unwrap();
        let res = client
            .chat_stream_cancellable(
                &[ChatMessage::user("hi")],
                &[],
                CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(res.content, "日本語");
        assert_eq!(res.finish_reason.as_deref(), Some("length"));
        assert!(res.done_seen);
        assert!(res.incomplete_tool_calls);
        assert!(!res.timings.timings_present);
    }
}
