//! OpenAI-compatible SSE streaming client + native Project NINE-Core telemetry/control integration.

use anyhow::{anyhow, Context, Result};
use futures_util::StreamExt;
use nine_protocol::{
    ChatMessage, NineCoreTelemetry, ToolCall, ToolCallFunction, ToolDefinition, TurnTimings,
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// Base OpenAI API URL, e.g. `http://127.0.0.1:9191/v1`
    pub api_base: String,
    /// Optional NINE-Core root URL, e.g. `http://127.0.0.1:9191`
    pub nine_core_base: String,
    pub api_key: String,
    pub model: String,
    pub temperature: f32,
    pub max_tokens: u32,
    pub reasoning_effort: String,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            api_base: "http://127.0.0.1:9191/v1".to_string(),
            nine_core_base: "http://127.0.0.1:9191".to_string(),
            api_key: "nine-local".to_string(),
            model: "Muse-Glimmer-1.5-30B-INT4-Q4_K".to_string(),
            temperature: 0.15,
            max_tokens: 4096,
            reasoning_effort: "low".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompletionResult {
    pub content: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub timings: TurnTimings,
}

#[derive(Debug, Clone)]
pub enum StreamChunk {
    Content(String),
    Reasoning(String),
}

#[derive(Clone)]
pub struct LlmClient {
    http: Client,
    pub config: ClientConfig,
}

impl LlmClient {
    pub fn new(config: ClientConfig) -> Result<Self> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(600))
            .build()?;
        Ok(Self { http, config })
    }

    /// Streams `/v1/chat/completions` with OpenAI tool definitions, invoking `on_chunk` for live deltas.
    pub async fn chat_stream<F>(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        mut on_chunk: F,
    ) -> Result<CompletionResult>
    where
        F: FnMut(StreamChunk),
    {
        let url = format!(
            "{}/chat/completions",
            self.config.api_base.trim_end_matches('/')
        );

        let wire_messages: Vec<Value> = messages
            .iter()
            .map(|m| {
                let mut obj = serde_json::Map::new();
                obj.insert("role".into(), json!(m.role));
                if let Some(c) = &m.content {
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

        let mut body = json!({
            "model": self.config.model,
            "messages": wire_messages,
            "temperature": self.config.temperature,
            "max_tokens": self.config.max_tokens,
            "stream": true,
            "stream_options": { "include_usage": true },
            "chat_template_kwargs": { "reasoning_effort": self.config.reasoning_effort },
        });
        if !tools.is_empty() {
            body["tools"] = json!(tools);
            body["tool_choice"] = json!("auto");
        }

        let t0 = Instant::now();
        let resp = self
            .http
            .post(&url)
            .bearer_auth(&self.config.api_key)
            .json(&body)
            .send()
            .await
            .with_context(|| {
                format!("Failed to reach LLM endpoint {url}. Is NINE-Core server running?")
            })?;

        if !resp.status().is_success() {
            let status = resp.status();
            let txt = resp.text().await.unwrap_or_default();
            return Err(anyhow!("LLM HTTP {status}: {txt}"));
        }

        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        let mut content = String::new();
        let mut reasoning = String::new();
        let mut ttft_ms: Option<f64> = None;
        let mut timings = TurnTimings::default();

        // Tool call assembly map keyed by delta.index
        #[derive(Default)]
        struct PendingCall {
            id: String,
            name: String,
            arguments: String,
        }
        let mut pending_calls: BTreeMap<usize, PendingCall> = BTreeMap::new();

        while let Some(item) = stream.next().await {
            let bytes = item?;
            buf.push_str(&String::from_utf8_lossy(&bytes));
            while let Some(pos) = buf.find('\n') {
                let line = buf[..pos].trim().to_string();
                buf.drain(..=pos);
                if !line.starts_with("data:") {
                    continue;
                }
                let data = line[5..].trim();
                if data.is_empty() || data == "[DONE]" {
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(data) else {
                    continue;
                };

                if let Some(t) = val.get("timings") {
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

                if let Some(delta) = val.pointer("/choices/0/delta") {
                    if let Some(r) = delta.get("reasoning_content").and_then(|v| v.as_str()) {
                        if !r.is_empty() {
                            if ttft_ms.is_none() {
                                ttft_ms = Some(t0.elapsed().as_secs_f64() * 1000.0);
                            }
                            reasoning.push_str(r);
                            on_chunk(StreamChunk::Reasoning(r.to_string()));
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
                                if let Some(a) = fn_obj.get("arguments").and_then(|v| v.as_str()) {
                                    entry.arguments.push_str(a);
                                }
                            }
                        }
                    }
                }
            }
        }

        timings.total_ms = t0.elapsed().as_secs_f64() * 1000.0;
        timings.ttft_ms = ttft_ms.unwrap_or(timings.total_ms);

        let mut tool_calls: Vec<ToolCall> = pending_calls
            .into_values()
            .filter(|p| !p.name.trim().is_empty())
            .map(|p| ToolCall {
                id: if p.id.is_empty() {
                    format!("call_{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
                } else {
                    p.id
                },
                kind: "function".to_string(),
                function: ToolCallFunction {
                    name: p.name.trim().to_string(),
                    arguments: if p.arguments.trim().is_empty() {
                        "{}".to_string()
                    } else {
                        p.arguments
                    },
                },
            })
            .collect();

        // Fallback parser: if a local model emits `<tool_call>{...}</tool_call>` inside content
        if tool_calls.is_empty() && content.contains("<tool_call>") {
            let parsed = parse_fallback_xml_tool_calls(&content);
            if !parsed.is_empty() {
                tool_calls = parsed;
            }
        }

        Ok(CompletionResult {
            content,
            reasoning,
            tool_calls,
            timings,
        })
    }

    /// Queries NINE-Core's `/nine/status` and `/nine/metrics` for live GPU/TPS/DFlash telemetry.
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
            out.split_mode = cfg
                .get("split_mode")
                .and_then(|v| v.as_str())
                .unwrap_or("-")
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
                out.rolling_draft_acceptance =
                    m.get("rolling_draft_acceptance").and_then(|v| v.as_f64());
            }
        }
        out
    }

    /// Switches NINE-Core's active profile (`CODING`, `AGENTIC`, `LONG_CONTEXT`, `VISION`, `BALANCED`, etc.).
    pub async fn switch_nine_core_profile(&self, profile: &str, ctx: Option<u32>) -> Result<Value> {
        let base = self.config.nine_core_base.trim_end_matches('/');
        let url = format!("{base}/nine/load");
        let mut payload = json!({ "profile": profile });
        if let Some(c) = ctx {
            payload["ctx"] = json!(c);
        }
        let resp = self
            .http
            .post(&url)
            .json(&payload)
            .timeout(Duration::from_secs(180))
            .send()
            .await?;
        let status = resp.status();
        let val = resp.json::<Value>().await?;
        if !status.is_success() {
            return Err(anyhow!("NINE-Core profile switch failed ({status}): {val}"));
        }
        Ok(val)
    }
}

#[derive(Deserialize, Serialize)]
struct XmlToolPayload {
    name: String,
    #[serde(default)]
    arguments: Value,
}

fn parse_fallback_xml_tool_calls(text: &str) -> Vec<ToolCall> {
    let re = regex::Regex::new(r"(?s)<tool_call>\s*(\{.*?\})\s*</tool_call>").unwrap();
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
}
