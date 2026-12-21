//! Direct integration tools with Project NINE-Core (`http://127.0.0.1:9191/nine/*`).

use crate::{AgentTool, ToolContext};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use nine_protocol::{SideEffectClass, ToolCategory, ToolOutput, ToolRisk};
use serde_json::{json, Value};

pub struct NineCoreStatusTool;
#[async_trait]
impl AgentTool for NineCoreStatusTool {
    fn name(&self) -> &str {
        "nine_core_status"
    }
    fn description(&self) -> &str {
        "Inspect live NINE-Core inference engine status (GPU0/GPU1 VRAM, temp, active profile, DFlash-2, rolling TPS)."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::NineCore
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }
    async fn execute(&self, _args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let tel = ctx.llm_client.fetch_nine_core_telemetry().await;
        if !tel.connected {
            return Ok(ToolOutput::err(
                "NINE-Core management API is not reachable at configured nine_core_base.",
            ));
        }
        let mut out = ToolOutput::ok(serde_json::to_string_pretty(&tel)?);
        out.metadata = Some(json!(tel));
        Ok(out)
    }
}

pub struct NineCoreSwitchProfileTool;
#[async_trait]
impl AgentTool for NineCoreSwitchProfileTool {
    fn name(&self) -> &str {
        "nine_core_switch_profile"
    }
    fn description(&self) -> &str {
        "Switch the active NINE-Core execution profile (e.g. CODING for 110 tok/s, AGENTIC, BALANCED, LONG_CONTEXT 128K, VISION)."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::SystemAction
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::NineCore
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::EngineConfig
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "profile": { "type": "string", "enum": ["BALANCED", "FAST_DECODE", "FAST_PREFILL", "CODING", "AGENTIC", "LONG_CONTEXT", "LOW_POWER", "LOW_VRAM", "VISION"] },
                "ctx": { "type": "integer", "description": "Optional context length override" }
            },
            "required": ["profile"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let profile = args
            .get("profile")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'profile'"))?;
        let ctx_len = args.get("ctx").and_then(|v| v.as_u64()).map(|v| v as u32);
        let res = ctx
            .llm_client
            .switch_nine_core_profile(profile, ctx_len)
            .await?;
        Ok(ToolOutput::ok(format!(
            "Switched NINE-Core profile to {profile}: {}",
            res.get("state").and_then(|v| v.as_str()).unwrap_or("ok")
        )))
    }
}
