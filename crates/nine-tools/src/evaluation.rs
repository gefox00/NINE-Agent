//! Self-Verification Loop & Artifact Evaluation Tools (`evaluation.rs`, Phase 6).
//!
//! Loop stages: `Plan -> Execute -> Observe -> Evaluate -> Diagnose -> Repair -> Verify -> Record`.
//! Prevents subjective LLM "done" claims by grounding evaluation in measured metrics,
//! exit codes, schema/geometry checks, and pixel comparisons.

use crate::analyzers::{detect_file_signature, select_analyzer};
use crate::{AgentTool, ToolContext};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use nine_protocol::{SideEffectClass, ToolCategory, ToolOutput, ToolRisk};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationStage {
    Plan,
    Execute,
    Observe,
    Evaluate,
    Diagnose,
    Repair,
    Verify,
    Record,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationBudget {
    pub max_iterations: usize,
    pub max_seconds: u64,
    pub max_tokens: usize,
    pub max_tool_calls: usize,
}

impl Default for VerificationBudget {
    fn default() -> Self {
        Self {
            max_iterations: 4,
            max_seconds: 180,
            max_tokens: 32_000,
            max_tool_calls: 24,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationStepRecord {
    pub stage: VerificationStage,
    pub iteration: usize,
    pub passed: bool,
    pub evidence: String,
    pub metrics: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationLoopState {
    pub goal: String,
    pub budget: VerificationBudget,
    pub iteration: usize,
    pub tool_calls_used: usize,
    pub tokens_used: usize,
    pub verified: bool,
    pub steps: Vec<VerificationStepRecord>,
}

impl VerificationLoopState {
    pub fn new(goal: impl Into<String>, budget: VerificationBudget) -> Self {
        Self {
            goal: goal.into(),
            budget,
            iteration: 0,
            tool_calls_used: 0,
            tokens_used: 0,
            verified: false,
            steps: Vec::new(),
        }
    }

    pub fn can_continue(&self) -> bool {
        !self.verified
            && self.iteration < self.budget.max_iterations
            && self.tool_calls_used < self.budget.max_tool_calls
            && self.tokens_used < self.budget.max_tokens
    }

    pub fn record(
        &mut self,
        stage: VerificationStage,
        passed: bool,
        evidence: impl Into<String>,
        metrics: Value,
    ) {
        if stage == VerificationStage::Verify && passed {
            self.verified = true;
        }
        if stage == VerificationStage::Execute {
            self.iteration += 1;
        }
        self.steps.push(VerificationStepRecord {
            stage,
            iteration: self.iteration,
            passed,
            evidence: evidence.into(),
            metrics,
        });
    }
}

fn resolve_artifact_path(workspace: &Path, raw: &str) -> Result<PathBuf> {
    let p = PathBuf::from(raw);
    let candidate = if p.is_absolute() {
        p
    } else {
        workspace.join(p)
    };
    let ws_c = std::fs::canonicalize(workspace)?;
    let tgt_c = std::fs::canonicalize(&candidate)
        .map_err(|_| anyhow!("Artifact not found: {}", candidate.display()))?;
    if !tgt_c.starts_with(&ws_c) {
        return Err(anyhow!("Artifact path outside workspace rejected"));
    }
    Ok(tgt_c)
}

/// Pure-Rust PNG pixel comparison returning MSE, MAE, similarity ratio, and dimension match.
pub fn compare_png_images(path_a: &Path, path_b: &Path) -> Result<Value> {
    let img_a = image::open(path_a)?.to_rgb8();
    let img_b = image::open(path_b)?.to_rgb8();
    let (wa, ha) = img_a.dimensions();
    let (wb, hb) = img_b.dimensions();
    let dims_match = wa == wb && ha == hb;
    let cw = wa.min(wb).min(512);
    let ch = ha.min(hb).min(512);
    if cw == 0 || ch == 0 {
        return Err(anyhow!("Zero-sized image"));
    }
    let mut sq_err = 0.0f64;
    let mut abs_err = 0.0f64;
    let mut n = 0.0f64;
    for y in 0..ch {
        for x in 0..cw {
            let sx_a = (x * wa) / cw;
            let sy_a = (y * ha) / ch;
            let sx_b = (x * wb) / cw;
            let sy_b = (y * hb) / ch;
            let pa = img_a.get_pixel(sx_a, sy_a);
            let pb = img_b.get_pixel(sx_b, sy_b);
            for k in 0..3 {
                let d = f64::from(pa[k]) - f64::from(pb[k]);
                sq_err += d * d;
                abs_err += d.abs();
                n += 1.0;
            }
        }
    }
    let mse = sq_err / n.max(1.0);
    let mae = abs_err / n.max(1.0);
    let psnr = if mse <= 1e-12 {
        99.0
    } else {
        10.0 * ((255.0f64 * 255.0) / mse).log10()
    };
    let similarity = (1.0 - (mae / 255.0)).clamp(0.0, 1.0);
    Ok(json!({
        "dims_a": [wa, ha],
        "dims_b": [wb, hb],
        "dims_match": dims_match,
        "sampled_size": [cw, ch],
        "mse": (mse * 100.0).round() / 100.0,
        "mae": (mae * 100.0).round() / 100.0,
        "psnr_db": (psnr * 100.0).round() / 100.0,
        "pixel_similarity": (similarity * 10000.0).round() / 10000.0,
    }))
}

pub struct ArtifactInspectTool;
#[async_trait]
impl AgentTool for ArtifactInspectTool {
    fn name(&self) -> &str {
        "artifact_inspect"
    }
    fn description(&self) -> &str {
        "Inspect a workspace artifact (Blender .blend, CAD/3D mesh, code, ZIP, media, image) using specialized read-only analyzers separating measured vs estimated metrics."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Maker
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::None
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let raw = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'path'"))?;
        let path = resolve_artifact_path(&ctx.workspace, raw)?;
        let meta = std::fs::metadata(&path)?;
        let read_cap = (meta.len() as usize).min(2 * 1024 * 1024);
        let mut buf = vec![0u8; read_cap];
        use std::io::Read;
        let n = std::fs::File::open(&path)?.read(&mut buf)?;
        buf.truncate(n);
        let fname = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if let Some(analyzer) = select_analyzer(&fname, &buf) {
            let insp = analyzer.inspect(&fname, Some(&path), &buf)?;
            return Ok(ToolOutput::ok(serde_json::to_string_pretty(&insp)?));
        }
        let sig = detect_file_signature(&buf);
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "filename": fname,
            "size_bytes": meta.len(),
            "signature": sig,
            "note": "No specialized analyzer matched; returned signature metadata only."
        }))?))
    }
}

pub struct ArtifactValidateTool;
#[async_trait]
impl AgentTool for ArtifactValidateTool {
    fn name(&self) -> &str {
        "artifact_validate"
    }
    fn description(&self) -> &str {
        "Validate a workspace artifact for safety (executable spoofing, ZIP Slip/bomb) and structural integrity."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Maker
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let raw = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'path'"))?;
        let path = resolve_artifact_path(&ctx.workspace, raw)?;
        let bytes = std::fs::read(&path)?;
        let fname = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if let Some(analyzer) = select_analyzer(&fname, &bytes) {
            let rep = analyzer.validate(&fname, Some(&path), &bytes);
            return Ok(ToolOutput {
                ok: rep.valid,
                content: serde_json::to_string_pretty(&rep)?,
                diff: None,
                artifact_path: None,
                metadata: None,
            });
        }
        let sig = detect_file_signature(&bytes);
        let ok = !sig.is_executable;
        Ok(ToolOutput {
            ok,
            content: serde_json::to_string_pretty(&json!({ "valid": ok, "signature": sig }))?,
            diff: None,
            artifact_path: None,
            metadata: None,
        })
    }
}

pub struct ArtifactCompareTool;
#[async_trait]
impl AgentTool for ArtifactCompareTool {
    fn name(&self) -> &str {
        "artifact_compare"
    }
    fn description(&self) -> &str {
        "Compare two workspace artifacts (e.g. reference .blend/.glb/.stl vs newly generated model) returning measured dimension/count deltas."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Maker
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "reference_path": { "type": "string" },
                "candidate_path": { "type": "string" }
            },
            "required": ["reference_path", "candidate_path"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let a_raw = args
            .get("reference_path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'reference_path'"))?;
        let b_raw = args
            .get("candidate_path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'candidate_path'"))?;
        let pa = resolve_artifact_path(&ctx.workspace, a_raw)?;
        let pb = resolve_artifact_path(&ctx.workspace, b_raw)?;
        let ba = std::fs::read(&pa)?;
        let bb = std::fs::read(&pb)?;
        let fa = pa
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let fb = pb
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let ia = select_analyzer(&fa, &ba)
            .map(|an| an.inspect(&fa, Some(&pa), &ba))
            .transpose()?;
        let ib = select_analyzer(&fb, &bb)
            .map(|an| an.inspect(&fb, Some(&pb), &bb))
            .transpose()?;
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "reference": { "path": a_raw, "bytes": ba.len(), "measured": ia.map(|x| x.measured) },
            "candidate": { "path": b_raw, "bytes": bb.len(), "measured": ib.map(|x| x.measured) },
            "byte_delta": bb.len() as i64 - ba.len() as i64,
        }))?))
    }
}

pub struct RenderCompareTool;
#[async_trait]
impl AgentTool for RenderCompareTool {
    fn name(&self) -> &str {
        "render_compare"
    }
    fn description(&self) -> &str {
        "Compare two rendered PNG images pixel-by-pixel (MSE, MAE, PSNR dB, similarity ratio) inside the workspace."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Maker
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "reference_image": { "type": "string" },
                "candidate_image": { "type": "string" }
            },
            "required": ["reference_image", "candidate_image"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let a_raw = args
            .get("reference_image")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'reference_image'"))?;
        let b_raw = args
            .get("candidate_image")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'candidate_image'"))?;
        let pa = resolve_artifact_path(&ctx.workspace, a_raw)?;
        let pb = resolve_artifact_path(&ctx.workspace, b_raw)?;
        let res = compare_png_images(&pa, &pb)?;
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&res)?))
    }
}
