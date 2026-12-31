//! Modeling Backend Router & Unified High-Level Semantic Shape Tools.
//!
//! Routes high-level modeling requests across:
//! - `blender_native` (materials, rigging, animation, groom, final render/polish)
//! - `blender_agent_bridge` (out-of-tree GPL-3.0-or-later SDF Shape Program V1 subprocess)
//! - `sand3d` (isolated Apache-2.0 Python 3.13 + bpy 5.2 procedural/parametric engine)
//! - `solidcraft` (precision parametric CAD / mechanical tolerances)
//!
//! Enforces MIT license isolation (zero GPL code bundled) and Clean Room workflow rules
//! (`Generate`, `Reference`, `Modify`, `Assemble`, `Reuse`).

use crate::blender_tools::find_blender_binary;
use crate::{AgentTool, ToolContext};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use nine_protocol::{SideEffectClass, ToolCategory, ToolOutput, ToolRisk};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelingBackend {
    BlenderNative,
    BlenderAgentBridge,
    Sand3d,
    SolidCraft,
    Hybrid,
}

impl ModelingBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::BlenderNative => "blender_native",
            Self::BlenderAgentBridge => "blender_agent_bridge",
            Self::Sand3d => "sand3d",
            Self::SolidCraft => "solidcraft",
            Self::Hybrid => "hybrid",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "blender_native" | "native" | "blender" => Some(Self::BlenderNative),
            "blender_agent_bridge" | "agent_bridge" | "bab" => Some(Self::BlenderAgentBridge),
            "sand3d" | "s3d" => Some(Self::Sand3d),
            "solidcraft" | "cad" => Some(Self::SolidCraft),
            "hybrid" => Some(Self::Hybrid),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelingWorkflowMode {
    Generate,
    Reference,
    Modify,
    Assemble,
    Reuse,
}

impl ModelingWorkflowMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Generate => "generate",
            Self::Reference => "reference",
            Self::Modify => "modify",
            Self::Assemble => "assemble",
            Self::Reuse => "reuse",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "generate" | "clean_room" | "cleanroom" => Some(Self::Generate),
            "reference" => Some(Self::Reference),
            "modify" => Some(Self::Modify),
            "assemble" => Some(Self::Assemble),
            "reuse" => Some(Self::Reuse),
            _ => None,
        }
    }

    pub fn forbids_existing_meshes(&self) -> bool {
        matches!(self, Self::Generate | Self::Reference)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendCapability {
    pub backend: ModelingBackend,
    pub available: bool,
    pub license: String,
    pub runtime_isolation: String,
    pub version_hint: String,
    pub strengths: Vec<String>,
    pub limits: Vec<String>,
    pub entry_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendRoute {
    pub primary: ModelingBackend,
    pub polish: Option<ModelingBackend>,
    pub workflow_mode: ModelingWorkflowMode,
    pub clean_room_blocks_existing_meshes: bool,
    pub rationale: String,
    pub recommended_tools: Vec<String>,
    pub fallback: ModelingBackend,
}

fn find_system_python() -> Option<PathBuf> {
    let fixed = PathBuf::from(r"C:\Program Files\PyManager\python.exe");
    if fixed.is_file() {
        return Some(fixed);
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let p313 = PathBuf::from(local)
            .join("Programs")
            .join("Python")
            .join("Python313")
            .join("python.exe");
        if p313.is_file() {
            return Some(p313);
        }
    }
    which_simple("python.exe").or_else(|| which_simple("python"))
}

fn which_simple(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn detect_solidcraft() -> Option<PathBuf> {
    let fixed = PathBuf::from(r"C:\Program Files\SolidCraft\solidcraft.exe");
    if fixed.is_file() {
        return Some(fixed);
    }
    which_simple("solidcraft.exe").or_else(|| which_simple("solidcraft"))
}

/// Checks real on-disk availability of all 4 modeling backends (never fabricates availability).
pub fn probe_modeling_capabilities(workspace: &Path) -> Vec<BackendCapability> {
    let blender = find_blender_binary();
    let bab_dir = workspace
        .join(".nine-agent")
        .join("backends")
        .join("blender-agent-bridge")
        .join("addon")
        .join("claude_blender");
    let bab_adapter = workspace.join("scripts").join("bab_shape_mcp.py");
    let sand3d_py = workspace
        .join(".nine-agent")
        .join("venvs")
        .join("sand3d")
        .join("Scripts")
        .join("python.exe");
    let sand3d_adapter = workspace.join("scripts").join("sand3d_mcp.py");
    let solidcraft = detect_solidcraft();

    vec![
        BackendCapability {
            backend: ModelingBackend::BlenderNative,
            available: blender.is_some(),
            license: "GPL-3.0-or-later (external CLI subprocess)".into(),
            runtime_isolation: "headless `blender -b --factory-startup`".into(),
            version_hint: "detected on host (Blender 5.3.1 verified)".into(),
            strengths: vec![
                "materials & shaders".into(),
                "rigging & armature".into(),
                "animation & NLA".into(),
                "fur/groom & final renders".into(),
                "GLB/FBX/STL export".into(),
            ],
            limits: vec![
                "verbose bpy code inflates LLM token usage for primary organic sculpting".into(),
            ],
            entry_path: blender.as_ref().map(|p| p.display().to_string()),
        },
        BackendCapability {
            backend: ModelingBackend::BlenderAgentBridge,
            available: blender.is_some() && bab_dir.is_dir() && bab_adapter.is_file(),
            license: "GPL-3.0-or-later (out-of-tree package; zero GPL code copied into MIT repo)"
                .into(),
            runtime_isolation: "headless subprocess via scripts/bab_shape_mcp.py".into(),
            version_hint: "0.5.6 (Shape Program V1, adaptive_dual + uniform)".into(),
            strengths: vec![
                "SDF smooth boolean blending".into(),
                "variable-radius curved sweeps".into(),
                "watertight manifold uniform & adaptive_dual QEF output".into(),
                "non-mutating SDF sampling & digest-tracked updates".into(),
            ],
            limits: vec![
                "64 nodes max, 64 sweep points max, resolution 8..96".into(),
                "no native hair/groom or UV painting (pair with blender_native)".into(),
            ],
            entry_path: bab_adapter
                .is_file()
                .then(|| bab_adapter.display().to_string()),
        },
        BackendCapability {
            backend: ModelingBackend::Sand3d,
            available: sand3d_py.is_file() && sand3d_adapter.is_file(),
            license: "Apache-2.0".into(),
            runtime_isolation: "isolated uv Python 3.13 venv (bpy 5.2.6 LTS)".into(),
            version_hint: "1.8.0 (94 public verbs)".into(),
            strengths: vec![
                "token-efficient declarative Python DSL (2-6x shorter than raw bpy)".into(),
                "loft / station / spline / sweep / branches / tufts / field".into(),
                "deterministic reproducible mesh generation (fingerprint)".into(),
                "GLB / URDF / USDA / IFC / OBJ / STL export & mechanical joints".into(),
            ],
            limits: vec![
                "no built-in MCP server (wrapped by scripts/sand3d_mcp.py)".into(),
                "pins bpy>=5.2,<5.3 on Python 3.13 (kept isolated from Blender 5.3.1)".into(),
            ],
            entry_path: sand3d_adapter
                .is_file()
                .then(|| sand3d_adapter.display().to_string()),
        },
        BackendCapability {
            backend: ModelingBackend::SolidCraft,
            available: solidcraft.is_some(),
            license: "External app".into(),
            runtime_isolation: "separate desktop/MCP server".into(),
            version_hint: "local binary detected".into(),
            strengths: vec![
                "precision dimensional constraints".into(),
                "3D print tolerances & engineering drawings".into(),
                "rigid mechanical assemblies".into(),
            ],
            limits: vec!["not intended for organic animal sculpting or fur".into()],
            entry_path: solidcraft.map(|p| p.display().to_string()),
        },
    ]
}

/// Deterministic, zero-LLM router picking the best modeling backend(s) from verified capabilities.
pub fn route_modeling_task(
    prompt: &str,
    workflow_mode: ModelingWorkflowMode,
    caps: &[BackendCapability],
) -> BackendRoute {
    let p = prompt.to_lowercase();
    let has = |keys: &[&str]| keys.iter().any(|k| p.contains(k));
    let avail = |b: ModelingBackend| caps.iter().any(|c| c.backend == b && c.available);

    let is_cad = has(&[
        "bracket",
        "mount",
        "enclosure",
        "gear",
        "thread",
        "tolerance",
        "clearance",
        "cad",
        "step",
        "dxf",
        "3d print",
        "ブラケット",
        "歯車",
        "寸法",
        "嵌合",
        "機構",
        "3dプリント",
    ]);
    let is_polish = has(&[
        "rig",
        "armature",
        "animation",
        "shader",
        "groom",
        "fur",
        "uv",
        "render",
        "リグ",
        "ボーン",
        "アニメーション",
        "毛並み",
        "レンダリング",
        "マテリアル",
    ]);
    let is_organic = has(&[
        "fox",
        "animal",
        "creature",
        "tail",
        "muzzle",
        "skull",
        "head",
        "cheek",
        "limb",
        "sdf",
        "organic",
        "blob",
        "blend",
        "smooth",
        "狐",
        "キツネ",
        "動物",
        "尻尾",
        "頭蓋",
        "マズル",
        "四肢",
        "有機",
        "曲面",
        "滑らか",
        "キャラ",
    ]);
    let is_procedural = has(&[
        "parametric",
        "procedural",
        "loft",
        "spline",
        "branch",
        "tree",
        "vase",
        "rock",
        "coral",
        "urdf",
        "ifc",
        "sand3d",
        "再現",
        "パラメトリック",
        "プロシージャル",
        "枝",
        "木",
        "岩",
    ]);

    let (mut primary, mut polish, rationale, mut tools) = if is_cad && !is_organic {
        (
            if avail(ModelingBackend::SolidCraft) {
                ModelingBackend::SolidCraft
            } else if avail(ModelingBackend::Sand3d) {
                ModelingBackend::Sand3d
            } else {
                ModelingBackend::BlenderNative
            },
            Some(ModelingBackend::BlenderNative),
            "Precision mechanical/dimensional task routes to CAD (SolidCraft) or parametric sand3d.".to_string(),
            vec!["modeling_backend_status".into(), "blender_validate_geometry".into()],
        )
    } else if is_organic && is_procedural {
        (
            if avail(ModelingBackend::BlenderAgentBridge) && avail(ModelingBackend::Sand3d) {
                ModelingBackend::Hybrid
            } else if avail(ModelingBackend::BlenderAgentBridge) {
                ModelingBackend::BlenderAgentBridge
            } else {
                ModelingBackend::Sand3d
            },
            Some(ModelingBackend::BlenderNative),
            "Combined organic + parametric request uses BAB SDF for continuous masses, sand3d for swept/lofted parts, and Blender Native for finishing.".to_string(),
            vec!["modeling_compile_semantic".into(), "blender_render".into(), "blender_validate_geometry".into()],
        )
    } else if is_organic {
        (
            if avail(ModelingBackend::BlenderAgentBridge) {
                ModelingBackend::BlenderAgentBridge
            } else if avail(ModelingBackend::Sand3d) {
                ModelingBackend::Sand3d
            } else {
                ModelingBackend::BlenderNative
            },
            is_polish.then_some(ModelingBackend::BlenderNative).or(Some(ModelingBackend::BlenderNative)),
            "Organic continuous forms (skull/muzzle, blended torso/neck, smooth tail) route to BAB Implicit Shape Programs (SDF), then Blender Native for materials/fur/renders.".to_string(),
            vec!["modeling_compile_semantic".into(), "blender_render".into(), "blender_validate_geometry".into()],
        )
    } else if is_procedural {
        (
            if avail(ModelingBackend::Sand3d) {
                ModelingBackend::Sand3d
            } else if avail(ModelingBackend::BlenderAgentBridge) {
                ModelingBackend::BlenderAgentBridge
            } else {
                ModelingBackend::BlenderNative
            },
            is_polish.then_some(ModelingBackend::BlenderNative),
            "Parametric/procedural repeatable shapes (loft, spline, branches, joints, multi-format export) route to sand3d for token efficiency and determinism.".to_string(),
            vec!["modeling_compile_semantic".into(), "blender_validate_geometry".into()],
        )
    } else {
        (
            ModelingBackend::BlenderNative,
            None,
            "General scene editing, rigging, materials, animation, or rendering routes to Blender Native.".to_string(),
            vec!["blender_execute".into(), "blender_render".into(), "blender_validate_geometry".into()],
        )
    };

    if !avail(primary) && primary != ModelingBackend::Hybrid {
        primary = ModelingBackend::BlenderNative;
        polish = None;
        tools = vec!["blender_execute".into(), "blender_render".into()];
    }
    let fallback =
        if primary == ModelingBackend::BlenderAgentBridge && avail(ModelingBackend::Sand3d) {
            ModelingBackend::Sand3d
        } else if primary == ModelingBackend::Sand3d && avail(ModelingBackend::BlenderAgentBridge) {
            ModelingBackend::BlenderAgentBridge
        } else {
            ModelingBackend::BlenderNative
        };

    BackendRoute {
        primary,
        polish,
        workflow_mode,
        clean_room_blocks_existing_meshes: workflow_mode.forbids_existing_meshes(),
        rationale,
        recommended_tools: tools,
        fallback,
    }
}

/// Clean Room guard blocking reuse of existing `.blend` / `.glb` assets during `generate` / `reference`.
pub fn check_clean_room_forbidden_asset(
    workflow_mode: ModelingWorkflowMode,
    text_or_path: &str,
) -> Result<(), String> {
    if !workflow_mode.forbids_existing_meshes() {
        return Ok(());
    }
    let lower = text_or_path.replace('\\', "/").to_ascii_lowercase();
    let blocked = [
        "kohaku_redfox",
        "kohaku_motions",
        "fox_model.glb",
        "sept-b003.glb",
        "red_fox.glb",
        "red_fox_summer_rigged.glb",
        "blender_ez8_224140.glb",
    ];
    for pat in blocked {
        if lower.contains(pat) {
            return Err(format!(
                "CLEAN_ROOM_VIOLATION: workflow_mode='{}' forbids reusing existing 3D asset matching '{pat}'",
                workflow_mode.as_str()
            ));
        }
    }
    Ok(())
}

pub struct ModelingBackendStatusTool;
#[async_trait]
impl AgentTool for ModelingBackendStatusTool {
    fn name(&self) -> &str {
        "modeling_backend_status"
    }
    fn description(&self) -> &str {
        "Report live availability, licenses, strengths, and limits of modeling backends (blender_native, blender_agent_bridge, sand3d, solidcraft)."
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
        json!({"type": "object", "properties": {}})
    }
    async fn execute(&self, _args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let caps = probe_modeling_capabilities(&ctx.workspace);
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "backends": caps,
            "workflow_modes": ["generate", "reference", "modify", "assemble", "reuse"],
            "clean_room_note": "In generate/reference mode, technical docs are allowed via RAG while existing 3D meshes are blocked."
        }))?))
    }
}

pub struct ModelingRouteTaskTool;
#[async_trait]
impl AgentTool for ModelingRouteTaskTool {
    fn name(&self) -> &str {
        "modeling_route_task"
    }
    fn description(&self) -> &str {
        "Deterministically select primary/polish modeling backend and Clean Room policy for a 3D task."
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
            "required": ["prompt"],
            "properties": {
                "prompt": {"type": "string"},
                "workflow_mode": {
                    "type": "string",
                    "enum": ["generate", "reference", "modify", "assemble", "reuse"]
                }
            }
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let prompt = args
            .get("prompt")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'prompt'"))?;
        let wf = args
            .get("workflow_mode")
            .and_then(|v| v.as_str())
            .and_then(ModelingWorkflowMode::parse)
            .unwrap_or(ModelingWorkflowMode::Generate);
        let caps = probe_modeling_capabilities(&ctx.workspace);
        let route = route_modeling_task(prompt, wf, &caps);
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&route)?))
    }
}

pub struct ModelingCompileSemanticTool;
#[async_trait]
impl AgentTool for ModelingCompileSemanticTool {
    fn name(&self) -> &str {
        "modeling_compile_semantic"
    }
    fn description(&self) -> &str {
        "Generate watertight organic/procedural geometry from a compact semantic spec via blender_agent_bridge (SDF) or sand3d (loft/sweep/blend/branches)."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::SystemAction
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Maker
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::WorkspaceFile
    }
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["backend", "semantic_spec"],
            "properties": {
                "backend": {
                    "type": "string",
                    "enum": ["blender_agent_bridge", "sand3d"]
                },
                "workflow_mode": {
                    "type": "string",
                    "enum": ["generate", "reference", "modify", "assemble", "reuse"]
                },
                "semantic_spec": {"type": "object"},
                "output_dir": {"type": "string"},
                "meshing_mode": {"type": "string", "enum": ["uniform", "adaptive_dual"]},
                "resolution": {"type": "integer", "minimum": 8, "maximum": 96}
            }
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        self.execute_cancellable(args, ctx, CancellationToken::new())
            .await
    }
    async fn execute_cancellable(
        &self,
        args: Value,
        ctx: &ToolContext,
        cancel: CancellationToken,
    ) -> Result<ToolOutput> {
        let backend_raw = args
            .get("backend")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'backend'"))?;
        let backend = ModelingBackend::parse(backend_raw)
            .ok_or_else(|| anyhow!("unknown backend '{backend_raw}'"))?;
        let wf = args
            .get("workflow_mode")
            .and_then(|v| v.as_str())
            .and_then(ModelingWorkflowMode::parse)
            .unwrap_or(ModelingWorkflowMode::Generate);
        let spec = args
            .get("semantic_spec")
            .ok_or_else(|| anyhow!("missing 'semantic_spec'"))?;
        let spec_str = serde_json::to_string(spec)?;
        if let Err(e) = check_clean_room_forbidden_asset(wf, &spec_str) {
            return Ok(ToolOutput::err(e));
        }

        let Some(py) = find_system_python() else {
            return Ok(ToolOutput::err(
                "No Python interpreter found to launch modeling adapter",
            ));
        };
        let (script, tool_name, call_args) = match backend {
            ModelingBackend::BlenderAgentBridge => {
                let s = ctx.workspace.join("scripts").join("bab_shape_mcp.py");
                let mut payload = json!({ "semantic_spec": spec });
                if let Some(d) = args.get("output_dir") {
                    payload["output_dir"] = d.clone();
                }
                if let Some(m) = args.get("meshing_mode") {
                    payload["meshing_mode"] = m.clone();
                }
                if let Some(r) = args.get("resolution") {
                    payload["resolution"] = r.clone();
                }
                (s, "bab_compile_semantic_shape", payload)
            }
            ModelingBackend::Sand3d => {
                let s = ctx.workspace.join("scripts").join("sand3d_mcp.py");
                let mut payload = json!({ "semantic_spec": spec });
                if let Some(d) = args.get("output_dir") {
                    payload["output_dir"] = d.clone();
                }
                (s, "sand3d_compile_semantic_shape", payload)
            }
            other => {
                return Ok(ToolOutput::err(format!(
                    "modeling_compile_semantic supports 'blender_agent_bridge' or 'sand3d', not '{}'",
                    other.as_str()
                )));
            }
        };
        if !script.is_file() {
            return Ok(ToolOutput::err(format!(
                "Adapter script not found: {}",
                script.display()
            )));
        }

        let mut cmd = Command::new(py);
        cmd.arg(&script)
            .arg("--call")
            .arg(tool_name)
            .arg(serde_json::to_string(&call_args)?)
            .env("NINE_WORKSPACE", &ctx.workspace)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn()?;
        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();
        let stdout_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(mut p) = stdout_pipe.take() {
                use tokio::io::AsyncReadExt;
                let _ = p.read_to_end(&mut buf).await;
            }
            buf
        });
        let stderr_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(mut p) = stderr_pipe.take() {
                use tokio::io::AsyncReadExt;
                let _ = p.read_to_end(&mut buf).await;
            }
            buf
        });
        let status = tokio::select! {
            _ = cancel.cancelled() => {
                let outcome = crate::proc_tree::reap_child_tree(&mut child).await;
                if !outcome.is_tree_reaped() {
                    tracing::warn!(?outcome, "modeling cancel: process tree may still be alive");
                }
                let _ = crate::proc_tree::await_drain_bounded(stdout_task, 3).await;
                let _ = crate::proc_tree::await_drain_bounded(stderr_task, 3).await;
                return Ok(ToolOutput::err("modeling_compile_semantic cancelled"));
            }
            res = tokio::time::timeout(Duration::from_secs(180), child.wait()) => {
                match res {
                    Ok(Ok(s)) => s,
                    Ok(Err(e)) => {
                        let _ = crate::proc_tree::await_drain_bounded(stdout_task, 3).await;
                        let _ = crate::proc_tree::await_drain_bounded(stderr_task, 3).await;
                        return Ok(ToolOutput::err(format!("adapter spawn error: {e}")));
                    }
                    Err(_) => {
                        let outcome = crate::proc_tree::reap_child_tree(&mut child).await;
                        if !outcome.is_tree_reaped() {
                            tracing::warn!(?outcome, "modeling timeout: process tree may still be alive");
                        }
                        let _ = crate::proc_tree::await_drain_bounded(stdout_task, 3).await;
                        let _ = crate::proc_tree::await_drain_bounded(stderr_task, 3).await;
                        return Ok(ToolOutput::err("modeling_compile_semantic timed out after 180s (process tree terminated)"));
                    }
                }
            }
        };
        let output = std::process::Output {
            status,
            stdout: stdout_task.await.unwrap_or_default(),
            stderr: stderr_task.await.unwrap_or_default(),
        };
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Ok(ToolOutput::err(format!(
                "adapter exit {:?}: {} {}",
                output.status.code(),
                stdout.chars().take(600).collect::<String>(),
                stderr.chars().take(600).collect::<String>()
            )));
        }
        let parsed: Value =
            serde_json::from_str(&stdout).unwrap_or_else(|_| json!({"raw": stdout}));
        let ok = parsed.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        let mut out = if ok {
            ToolOutput::ok(serde_json::to_string_pretty(&parsed)?)
        } else {
            ToolOutput::err(serde_json::to_string_pretty(&parsed)?)
        };
        if let Some(glb) = parsed.get("glb_path").and_then(|v| v.as_str()) {
            out.artifact_path = Some(glb.to_string());
        }
        out.metadata = Some(parsed);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_avail() -> Vec<BackendCapability> {
        [
            ModelingBackend::BlenderNative,
            ModelingBackend::BlenderAgentBridge,
            ModelingBackend::Sand3d,
            ModelingBackend::SolidCraft,
        ]
        .into_iter()
        .map(|b| BackendCapability {
            backend: b,
            available: true,
            license: "test".into(),
            runtime_isolation: "test".into(),
            version_hint: "test".into(),
            strengths: vec![],
            limits: vec![],
            entry_path: None,
        })
        .collect()
    }

    #[test]
    fn test_router_selects_expected_backends() {
        let caps = all_avail();
        let org = route_modeling_task(
            "実在のアカギツネの頭蓋とマズルをSDFで滑らかに統合",
            ModelingWorkflowMode::Generate,
            &caps,
        );
        assert_eq!(org.primary, ModelingBackend::BlenderAgentBridge);
        assert_eq!(org.polish, Some(ModelingBackend::BlenderNative));
        assert!(org.clean_room_blocks_existing_meshes);

        let proc_r = route_modeling_task(
            "Create a parametric procedural vase with loft and URDF export",
            ModelingWorkflowMode::Generate,
            &caps,
        );
        assert_eq!(proc_r.primary, ModelingBackend::Sand3d);

        let cad = route_modeling_task(
            "Design a 3D print bracket with exact hole tolerance",
            ModelingWorkflowMode::Generate,
            &caps,
        );
        assert_eq!(cad.primary, ModelingBackend::SolidCraft);

        let hyb = route_modeling_task(
            "Organic fox tail using procedural loft and SDF smooth blend",
            ModelingWorkflowMode::Generate,
            &caps,
        );
        assert_eq!(hyb.primary, ModelingBackend::Hybrid);
    }

    #[test]
    fn test_clean_room_blocks_existing_assets_only_in_generate_reference() {
        assert!(check_clean_room_forbidden_asset(
            ModelingWorkflowMode::Generate,
            "load Kohaku_RedFox.blend"
        )
        .is_err());
        assert!(check_clean_room_forbidden_asset(
            ModelingWorkflowMode::Reference,
            "copy artifacts/fox_model.glb"
        )
        .is_err());
        assert!(check_clean_room_forbidden_asset(
            ModelingWorkflowMode::Reuse,
            "artifacts/fox_model.glb"
        )
        .is_ok());
        assert!(check_clean_room_forbidden_asset(
            ModelingWorkflowMode::Generate,
            "read docs/modeling/BACKEND_RESEARCH.md"
        )
        .is_ok());
    }

    #[test]
    fn test_router_falls_back_gracefully_when_backends_absent() {
        let only_native = vec![BackendCapability {
            backend: ModelingBackend::BlenderNative,
            available: true,
            license: "GPL".into(),
            runtime_isolation: "cli".into(),
            version_hint: "5.3".into(),
            strengths: vec![],
            limits: vec![],
            entry_path: None,
        }];
        let r = route_modeling_task("fox tail SDF", ModelingWorkflowMode::Generate, &only_native);
        assert_eq!(r.primary, ModelingBackend::BlenderNative);
    }
}
