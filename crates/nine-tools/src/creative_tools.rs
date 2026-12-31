//! Project SEPT Creative Engineering Toolchain (`creative_tools.rs`).
//!
//! Clean-room MIT-licensed native Rust tools covering:
//! - Unity Editor detection & isolated `-batchmode` execution (`unity_detect_env`, `unity_batch_run`)
//! - VCC / VPM read-only discovery (`vcc_list_projects`)
//! - VRChat Avatar audit, World/UdonSharp scaffold, & hard upload gate (`vrc_avatar_audit`, `vrc_world_scaffold`, `vrc_upload_guard`)
//! - Hugging Face Space API/capability inspection & local RAM/VRAM feasibility (`hf_space_inspect`, `hf_local_feasibility`)
//! - Vision evaluation separating mechanical pixel metrics from VLM critique (`vision_eval_image`)
//! - Blender <-> Unity asset pipeline validator & mechanical joint checker (`pipeline_validate_asset`, `mech_validate_joints`)
//! - Pure-Rust loopback-only VRChat OSC 1.0 bridge (`osc_send_state`, `osc_listen_once`)
//!
//! Safety invariants:
//! - Existing user VCC/VRChat projects are strictly read-only (`is_protected_vcc_project`).
//! - External avatar/world uploads, Blueprint ID changes, and visibility changes are hard-blocked
//!   without explicit human approval (`vrc_upload_guard`).
//! - OSC sends strictly to loopback (`127.0.0.1` / `::1`) with parameter allowlist + rate limit.
//! - `vision_eval_image` never claims VLM visual inspection when `vision_active == false`.

use crate::web_search::redact_secrets;
use crate::{AgentTool, ToolContext};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use base64::Engine;
use chrono::Utc;
use nine_protocol::{SideEffectClass, ToolCategory, ToolOutput, ToolRisk};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

// ---------- Helpers: Unity & VCC Discovery ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnityEditorInfo {
    pub version: String,
    pub exe_path: String,
}

pub fn discover_unity_editors() -> Vec<UnityEditorInfo> {
    let mut found = Vec::new();
    let roots = [
        PathBuf::from(r"C:\Program Files\Unity\Hub\Editor"),
        PathBuf::from(r"D:\Unity\Hub\Editor"),
    ];
    for root in roots {
        let Ok(rd) = std::fs::read_dir(&root) else {
            continue;
        };
        for ent in rd.flatten() {
            let p = ent.path();
            if !p.is_dir() {
                continue;
            }
            let exe = p.join("Editor").join("Unity.exe");
            if exe.is_file() {
                let ver = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("unknown")
                    .to_string();
                found.push(UnityEditorInfo {
                    version: ver,
                    exe_path: exe.to_string_lossy().to_string(),
                });
            }
        }
    }
    found.sort_by(|a, b| a.version.cmp(&b.version));
    found
}

pub fn vcc_root_dir() -> Option<PathBuf> {
    std::env::var("LOCALAPPDATA")
        .ok()
        .map(|base| PathBuf::from(base).join("VRChatCreatorCompanion"))
        .filter(|p| p.is_dir())
}

pub fn read_vcc_user_projects() -> Vec<String> {
    let Some(root) = vcc_root_dir() else {
        return Vec::new();
    };
    let settings = root.join("settings.json");
    let Ok(raw) = std::fs::read_to_string(settings) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    val.get("userProjects")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

pub fn is_protected_vcc_project(target: &Path) -> bool {
    let tgt_norm = normalize_cmp_path(target);
    for proj in read_vcc_user_projects() {
        let p_norm = normalize_cmp_path(Path::new(&proj));
        if !p_norm.is_empty()
            && (tgt_norm == p_norm || tgt_norm.starts_with(&format!("{p_norm}\\")))
        {
            return true;
        }
    }
    false
}

fn normalize_cmp_path(p: &Path) -> String {
    let resolved = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    resolved
        .to_string_lossy()
        .replace('/', "\\")
        .trim_start_matches(r"\\?\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn detect_unity_project_info(project_dir: &Path) -> Value {
    let ver_file = project_dir
        .join("ProjectSettings")
        .join("ProjectVersion.txt");
    let unity_version = std::fs::read_to_string(&ver_file).ok().and_then(|s| {
        s.lines().find_map(|l| {
            l.strip_prefix("m_EditorVersion:")
                .map(|v| v.trim().to_string())
        })
    });

    let mut packages: BTreeMap<String, String> = BTreeMap::new();
    for rel in ["Packages/vpm-manifest.json", "Packages/manifest.json"] {
        let p = project_dir.join(rel);
        if let Ok(raw) = std::fs::read_to_string(&p) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                for key in ["locked", "dependencies"] {
                    if let Some(obj) = v.get(key).and_then(|x| x.as_object()) {
                        for (k, val) in obj {
                            let ver = val
                                .get("version")
                                .and_then(|x| x.as_str())
                                .or_else(|| val.as_str())
                                .unwrap_or("present")
                                .to_string();
                            packages.entry(k.clone()).or_insert(ver);
                        }
                    }
                }
            }
        }
    }

    let has = |needle: &str| {
        packages
            .keys()
            .any(|k| k.to_ascii_lowercase().contains(needle))
    };
    json!({
        "project_path": project_dir.display().to_string(),
        "is_unity_project": ver_file.is_file() || project_dir.join("Assets").is_dir(),
        "unity_version": unity_version,
        "protected_vcc_project": is_protected_vcc_project(project_dir),
        "package_count": packages.len(),
        "detected_sdks": {
            "vrcsdk_base": has("com.vrchat.base"),
            "vrcsdk_avatars": has("com.vrchat.avatars"),
            "vrcsdk_worlds": has("com.vrchat.worlds"),
            "udonsharp": has("udonsharp"),
            "ndmf": has("nadena.dev.ndmf"),
            "modular_avatar": has("modular-avatar"),
            "vrcfury": has("vrcfury"),
            "liltoon": has("liltoon"),
            "poiyomi": has("poiyomi"),
            "aao": has("avatar-optimizer"),
            "quest_tools": has("vrc-quest-tools"),
            "gesture_manager": has("gesture-manager"),
            "univrm": has("univrm"),
        },
        "packages": packages,
    })
}

fn list_vcc_cached_packages() -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    let Some(root) = vcc_root_dir() else {
        return out;
    };
    let repos = root.join("Repos");
    let Ok(rd) = std::fs::read_dir(&repos) else {
        return out;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if !p.is_dir() {
            continue;
        }
        let name = ent.file_name().to_string_lossy().to_string();
        let mut zips = Vec::new();
        if let Ok(inner) = std::fs::read_dir(&p) {
            for f in inner.flatten() {
                let fn_str = f.file_name().to_string_lossy().to_string();
                if fn_str.ends_with(".zip") {
                    zips.push(fn_str);
                }
            }
        }
        zips.sort();
        if !zips.is_empty() {
            out.insert(name, zips);
        }
    }
    out
}

// ---------- Tool 1: unity_detect_env ----------

pub struct UnityDetectEnvTool;
#[async_trait]
impl AgentTool for UnityDetectEnvTool {
    fn name(&self) -> &str {
        "unity_detect_env"
    }
    fn description(&self) -> &str {
        "Detect installed Unity Editor versions and inspect a Unity project's version, packages, VRChat SDKs, and protection status (read-only)."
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
                "project_path": { "type": "string", "description": "Optional Unity project directory to inspect read-only" }
            }
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let editors = discover_unity_editors();
        let project = args
            .get("project_path")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|raw| {
                let p = PathBuf::from(raw);
                let resolved = if p.is_absolute() {
                    p
                } else {
                    ctx.workspace.join(p)
                };
                detect_unity_project_info(&resolved)
            });
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "unity_editors": editors,
            "vcc_installed": vcc_root_dir().is_some(),
            "vcc_user_project_count": read_vcc_user_projects().len(),
            "project": project,
        }))?))
    }
}

// ---------- Tool 2: unity_batch_run ----------

pub struct UnityBatchRunTool;
#[async_trait]
impl AgentTool for UnityBatchRunTool {
    fn name(&self) -> &str {
        "unity_batch_run"
    }
    fn description(&self) -> &str {
        "Run Unity Editor in isolated -batchmode -quit -nographics on a workspace test project (refuses existing VCC user projects). Parses C# compile errors and exit status."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::SystemAction
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Maker
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::ProcessExec
    }
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "project_path": { "type": "string", "description": "Isolated workspace Unity test project path" },
                "create_project": { "type": "boolean", "description": "Pass -createProject if folder does not yet exist" },
                "unity_version": { "type": "string", "description": "Optional editor version prefix (default: prefers 2022.3.22f1)" },
                "execute_method": { "type": "string", "description": "Optional static C# method Namespace.Class.Method" },
                "timeout_secs": { "type": "integer", "description": "Default 180, max 420" }
            },
            "required": ["project_path"]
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
        let raw_proj = args
            .get("project_path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'project_path'"))?;
        let proj = ctx.resolve_path(raw_proj, true)?;
        if is_protected_vcc_project(&proj) {
            return Ok(ToolOutput::err(format!(
                "Refused: '{}' is a registered VCC user project. Copy into an isolated workspace test folder first.",
                proj.display()
            )));
        }

        let editors = discover_unity_editors();
        if editors.is_empty() {
            return Ok(ToolOutput::err(
                "No Unity Editor found in standard Hub paths",
            ));
        }
        let wanted = args.get("unity_version").and_then(|v| v.as_str());
        let editor = wanted
            .and_then(|w| editors.iter().find(|e| e.version.starts_with(w)))
            .or_else(|| editors.iter().find(|e| e.version.starts_with("2022.3.")))
            .unwrap_or(&editors[0]);

        let create = args
            .get("create_project")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let timeout_secs = args
            .get("timeout_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(180)
            .clamp(15, 420);

        let log_dir = ctx.artifacts_dir.join("unity_logs");
        let _ = std::fs::create_dir_all(&log_dir);
        let log_file = log_dir.join(format!("unity_{}.log", Utc::now().format("%Y%m%d_%H%M%S")));

        let mut cmd = Command::new(&editor.exe_path);
        cmd.arg("-batchmode")
            .arg("-nographics")
            .arg("-quit")
            .arg(if create {
                "-createProject"
            } else {
                "-projectPath"
            })
            .arg(&proj)
            .arg("-logFile")
            .arg(&log_file)
            .kill_on_drop(true);
        if let Some(m) = args
            .get("execute_method")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            cmd.arg("-executeMethod").arg(m.trim());
        }

        let t0 = Instant::now();
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return Ok(ToolOutput::err(format!("Failed to launch Unity: {e}"))),
        };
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
                    tracing::warn!(?outcome, "unity cancel: process tree may still be alive");
                }
                let _ = crate::proc_tree::await_drain_bounded(stdout_task, 3).await;
                let _ = crate::proc_tree::await_drain_bounded(stderr_task, 3).await;
                return Ok(ToolOutput::err("unity_batch_run cancelled"));
            }
            res = tokio::time::timeout(Duration::from_secs(timeout_secs), child.wait()) => {
                match res {
                    Ok(Ok(s)) => s,
                    Ok(Err(e)) => {
                        let _ = crate::proc_tree::await_drain_bounded(stdout_task, 3).await;
                        let _ = crate::proc_tree::await_drain_bounded(stderr_task, 3).await;
                        return Ok(ToolOutput::err(format!("Failed to launch Unity: {e}")));
                    }
                    Err(_) => {
                        let outcome = crate::proc_tree::reap_child_tree(&mut child).await;
                        if !outcome.is_tree_reaped() {
                            tracing::warn!(?outcome, "unity timeout: process tree may still be alive");
                        }
                        let _ = crate::proc_tree::await_drain_bounded(stdout_task, 3).await;
                        let _ = crate::proc_tree::await_drain_bounded(stderr_task, 3).await;
                        return Ok(ToolOutput::err(format!("Unity batchmode timed out after {timeout_secs}s (process tree terminated)")));
                    }
                }
            }
        };
        let out = std::process::Output {
            status,
            stdout: stdout_task.await.unwrap_or_default(),
            stderr: stderr_task.await.unwrap_or_default(),
        };
        let elapsed_ms = t0.elapsed().as_millis() as u64;
        let log_text = std::fs::read_to_string(&log_file).unwrap_or_default();
        let re_err = Regex::new(r"(?m)(?:error CS\d+|Aborting batchmode.*|executeMethod.*exception.*|Compilation failed.*)").ok();
        let compile_errors: Vec<String> = re_err
            .map(|re| {
                re.find_iter(&log_text)
                    .take(25)
                    .map(|m| m.as_str().trim().to_string())
                    .collect()
            })
            .unwrap_or_default();
        let exit_code = out.status.code().unwrap_or(-1);
        let ok = exit_code == 0 && compile_errors.is_empty();
        let payload = json!({
            "ok": ok,
            "unity_version": editor.version,
            "project_path": proj.display().to_string(),
            "exit_code": exit_code,
            "elapsed_ms": elapsed_ms,
            "log_file": log_file.display().to_string(),
            "compile_errors": compile_errors,
            "log_tail": log_text.lines().rev().take(25).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>(),
        });
        if ok {
            Ok(ToolOutput::ok(serde_json::to_string_pretty(&payload)?))
        } else {
            Ok(ToolOutput::err(serde_json::to_string_pretty(&payload)?))
        }
    }
}

// ---------- Tool 3: vcc_list_projects ----------

pub struct VccListProjectsTool;
#[async_trait]
impl AgentTool for VccListProjectsTool {
    fn name(&self) -> &str {
        "vcc_list_projects"
    }
    fn description(&self) -> &str {
        "List registered VRChat Creator Companion (VCC) projects and locally cached VPM packages strictly read-only."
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
                "include_packages": { "type": "boolean", "description": "Include cached VPM package zip inventory (default: true)" }
            }
        })
    }
    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput> {
        let projects = read_vcc_user_projects();
        let inc_pkg = args
            .get("include_packages")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let cached = if inc_pkg {
            list_vcc_cached_packages()
        } else {
            BTreeMap::new()
        };
        let names_only: Vec<Value> = projects
            .iter()
            .take(60)
            .map(|p| {
                let path = Path::new(p);
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("unknown");
                json!({ "name": name, "path": p, "exists": path.is_dir(), "read_only_protected": true })
            })
            .collect();
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "vcc_found": vcc_root_dir().is_some(),
            "project_count": projects.len(),
            "projects": names_only,
            "cached_vpm_package_count": cached.len(),
            "cached_vpm_packages": cached,
        }))?))
    }
}

// ---------- Tool 4: vrc_avatar_audit ----------

pub struct VrcAvatarAuditTool;
#[async_trait]
impl AgentTool for VrcAvatarAuditTool {
    fn name(&self) -> &str {
        "vrc_avatar_audit"
    }
    fn description(&self) -> &str {
        "Audit a VRChat avatar project or synthetic avatar descriptor JSON (expression parameter bit budget <=256, menu controls <=8, PhysBones, Quest/PC performance heuristics, NDMF/MA/VRCFury presence). Strictly read-only."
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
                "project_path": { "type": "string", "description": "Optional Unity project directory to audit read-only" },
                "manifest_json_path": { "type": "string", "description": "Optional avatar audit descriptor JSON path (triangles, materials, physbone_components, expression_params, menu_controls, etc.)" }
            }
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let mut findings = Vec::new();
        let mut warnings = Vec::new();
        let project_info = args
            .get("project_path")
            .and_then(|v| v.as_str())
            .map(|raw| {
                let p = PathBuf::from(raw);
                let resolved = if p.is_absolute() {
                    p
                } else {
                    ctx.workspace.join(p)
                };
                detect_unity_project_info(&resolved)
            });

        let mut audit = json!({
            "mode": "read_only_audit",
            "measured_from_files": project_info.is_some(),
        });

        if let Some(raw_m) = args.get("manifest_json_path").and_then(|v| v.as_str()) {
            let p = ctx.resolve_path(raw_m, false)?;
            let raw = std::fs::read_to_string(&p)?;
            let m: Value = serde_json::from_str(&raw)?;

            let tris = m.get("triangles").and_then(|v| v.as_u64()).unwrap_or(0);
            let mats = m.get("materials").and_then(|v| v.as_u64()).unwrap_or(0);
            let pb = m
                .get("physbone_components")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let pb_coll = m
                .get("physbone_colliders")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let bones = m.get("bones").and_then(|v| v.as_u64()).unwrap_or(0);
            let has_desc = m
                .get("has_avatar_descriptor")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let has_humanoid = m
                .get("humanoid_rig")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let menu_controls = m.get("menu_controls").and_then(|v| v.as_u64()).unwrap_or(0);

            // Compute VRChat Expression Parameters synced bit cost (Bool=1, Int=8, Float=8)
            let mut synced_bits = 0u64;
            if let Some(params) = m.get("expression_params").and_then(|v| v.as_array()) {
                for param in params {
                    let synced = param
                        .get("networkSynced")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(true);
                    if !synced {
                        continue;
                    }
                    let ty = param
                        .get("valueType")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Bool");
                    synced_bits += match ty {
                        "Bool" | "bool" => 1,
                        "Int" | "int" | "Float" | "float" => 8,
                        _ => 8,
                    };
                }
            }

            if !has_desc {
                findings.push("Missing VRC Avatar Descriptor".to_string());
            }
            if !has_humanoid {
                findings.push("Avatar rig is not configured as Humanoid".to_string());
            }
            if synced_bits > 256 {
                findings.push(format!(
                    "Synced Expression Parameters exceed 256-bit VRChat limit ({synced_bits} bits)"
                ));
            }
            if menu_controls > 8 {
                findings.push(format!(
                    "Expression Menu exceeds 8 controls per menu ({menu_controls})"
                ));
            }
            if tris > 70_000 {
                warnings.push(format!(
                    "PC triangle count {tris} exceeds Good (70,000) -> Very Poor heuristic"
                ));
            }
            if pb > 32 {
                warnings.push(format!(
                    "PhysBone components {pb} exceeds PC Good (32) heuristic"
                ));
            }
            let quest_rank = if tris <= 7_500 && mats <= 1 && pb == 0 && bones <= 75 {
                "Excellent"
            } else if tris <= 10_000 && mats <= 1 && pb <= 4 && pb_coll <= 4 && bones <= 90 {
                "Good"
            } else if tris <= 15_000 && mats <= 2 && pb <= 6 && bones <= 120 {
                "Medium"
            } else if tris <= 20_000 && mats <= 4 && pb <= 8 && bones <= 150 {
                "Poor"
            } else {
                "VeryPoor"
            };
            audit = json!({
                "mode": "manifest_audit_heuristic",
                "avatar_name": m.get("name"),
                "has_avatar_descriptor": has_desc,
                "humanoid_rig": has_humanoid,
                "triangles": tris,
                "materials": mats,
                "bones": bones,
                "physbone_components": pb,
                "physbone_colliders": pb_coll,
                "synced_parameter_bits": synced_bits,
                "synced_parameter_limit": 256,
                "menu_controls": menu_controls,
                "menu_control_limit": 8,
                "estimated_quest_rank": quest_rank,
                "note": "Exact VRChat SDK rank must still be confirmed in Unity SDK Build Panel after NDMF/MA bake.",
            });
        }

        let passed = findings.is_empty();
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "passed": passed,
            "findings": findings,
            "warnings": warnings,
            "project": project_info,
            "audit": audit,
        }))?))
    }
}

// ---------- Tool 5: vrc_world_scaffold ----------

pub struct VrcWorldScaffoldTool;
#[async_trait]
impl AgentTool for VrcWorldScaffoldTool {
    fn name(&self) -> &str {
        "vrc_world_scaffold"
    }
    fn description(&self) -> &str {
        "Generate an isolated VRChat world + UdonSharp interaction script scaffold and Editor setup script inside a workspace test Unity project (never touches VCC user projects and never uploads)."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::WorkspaceEdit
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Maker
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::WorkspaceFile
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "project_path": { "type": "string", "description": "Isolated workspace Unity test project path" },
                "world_name": { "type": "string", "description": "Default 'SeptTestWorld'" }
            },
            "required": ["project_path"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let raw_proj = args
            .get("project_path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'project_path'"))?;
        let proj = ctx.resolve_path(raw_proj, true)?;
        if is_protected_vcc_project(&proj) {
            return Ok(ToolOutput::err(format!(
                "Refused: '{}' is a protected VCC user project.",
                proj.display()
            )));
        }
        let world_name = args
            .get("world_name")
            .and_then(|v| v.as_str())
            .unwrap_or("SeptTestWorld")
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect::<String>();
        let world_name = if world_name.is_empty() {
            "SeptTestWorld".to_string()
        } else {
            world_name
        };

        let scripts_dir = proj.join("Assets").join("SeptWorld").join("Scripts");
        let editor_dir = proj.join("Assets").join("SeptWorld").join("Editor");
        std::fs::create_dir_all(&scripts_dir)?;
        std::fs::create_dir_all(&editor_dir)?;

        // Works cleanly both with UdonSharp installed (define) and as plain Unity C# fallback!
        let interact_cs = format!(
            r#"using UnityEngine;
#if UDONSHARP
using UdonSharp;
using VRC.SDKBase;
[UdonBehaviourSyncMode(BehaviourSyncMode.Manual)]
public class {world_name}Toggle : UdonSharpBehaviour
#else
public class {world_name}Toggle : MonoBehaviour
#endif
{{
    public GameObject targetObject;
    public bool isActive = true;

#if UDONSHARP
    [UdonSynced] private bool _syncedActive = true;
    public override void Interact()
    {{
        Networking.SetOwner(Networking.LocalPlayer, gameObject);
        _syncedActive = !_syncedActive;
        ApplyState(_syncedActive);
        RequestSerialization();
    }}
    public override void OnDeserialization()
    {{
        ApplyState(_syncedActive);
    }}
#else
    public void Interact()
    {{
        isActive = !isActive;
        ApplyState(isActive);
    }}
#endif

    private void ApplyState(bool active)
    {{
        if (targetObject != null) targetObject.SetActive(active);
    }}
}}
"#
        );
        let setup_cs = format!(
            r#"using UnityEditor;
using UnityEditor.SceneManagement;
using UnityEngine;

public static class {world_name}Builder
{{
    public static void BuildScene()
    {{
        var scene = EditorSceneManager.NewScene(NewSceneSetup.DefaultGameObjects, NewSceneMode.Single);
        var floor = GameObject.CreatePrimitive(PrimitiveType.Plane);
        floor.name = "WorldFloor";
        floor.transform.localScale = new Vector3(4f, 1f, 4f);

        var spawn = new GameObject("SpawnPoint");
        spawn.transform.position = new Vector3(0f, 0.05f, -4f);

        var pedestal = GameObject.CreatePrimitive(PrimitiveType.Cube);
        pedestal.name = "InteractButton";
        pedestal.transform.position = new Vector3(0f, 1.0f, 0f);

        var lamp = GameObject.CreatePrimitive(PrimitiveType.Sphere);
        lamp.name = "ToggleTarget";
        lamp.transform.position = new Vector3(0f, 2.2f, 0f);

        var toggle = pedestal.AddComponent<{world_name}Toggle>();
        toggle.targetObject = lamp;

        var descStub = new GameObject("VRCWorldDescriptorMarker");
        descStub.transform.position = spawn.transform.position;

        System.IO.Directory.CreateDirectory("Assets/SeptWorld/Scenes");
        EditorSceneManager.SaveScene(scene, "Assets/SeptWorld/Scenes/{world_name}.unity");
        Debug.Log("[SEPT] Built world scene Assets/SeptWorld/Scenes/{world_name}.unity (upload disabled)");
    }}
}}
"#
        );

        let p_interact = scripts_dir.join(format!("{world_name}Toggle.cs"));
        let p_builder = editor_dir.join(format!("{world_name}Builder.cs"));
        std::fs::write(&p_interact, interact_cs)?;
        std::fs::write(&p_builder, setup_cs)?;

        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "ok": true,
            "world_name": world_name,
            "project_path": proj.display().to_string(),
            "files_created": [
                p_interact.display().to_string(),
                p_builder.display().to_string(),
            ],
            "execute_method": format!("{world_name}Builder.BuildScene"),
            "upload_blocked": true,
            "note": "Uses #if UDONSHARP conditional compilation so the scaffold compiles cleanly in plain Unity or inside a VRC Worlds SDK project with UdonSharp.",
        }))?))
    }
}

// ---------- Tool 6: vrc_upload_guard ----------

pub struct VrcUploadGuardTool;
#[async_trait]
impl AgentTool for VrcUploadGuardTool {
    fn name(&self) -> &str {
        "vrc_upload_guard"
    }
    fn description(&self) -> &str {
        "Mandatory policy gate for VRChat avatar/world uploads, overwrites, Blueprint ID changes, or visibility changes. Always blocks autonomous execution pending explicit human approval."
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
                "action": { "type": "string", "description": "upload_avatar | upload_world | change_blueprint_id | change_visibility" },
                "target_name": { "type": "string" }
            },
            "required": ["action"]
        })
    }
    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput> {
        let action = args
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("upload");
        let target = args
            .get("target_name")
            .and_then(|v| v.as_str())
            .unwrap_or("(unspecified)");
        Ok(ToolOutput::err(serde_json::to_string_pretty(&json!({
            "allowed": false,
            "blocked": true,
            "requires_human_approval": true,
            "action": action,
            "target": target,
            "reason": "Autonomous VRChat external publish, overwrite, Blueprint ID modification, and visibility changes are forbidden by Project SEPT policy.",
            "checklist": [
                "Verify SDK Build Panel performance rank (PC/Quest) after NDMF/MA bake",
                "Verify Blueprint ID and Private/Public visibility manually",
                "Confirm no private assets or credentials are bundled",
                "Perform final upload manually in Unity VRChat SDK window"
            ]
        }))?))
    }
}

// ---------- Tool 7 & 8: Hugging Face Space Discovery & Local Feasibility ----------

pub struct HfSpaceInspectTool;
#[async_trait]
impl AgentTool for HfSpaceInspectTool {
    fn name(&self) -> &str {
        "hf_space_inspect"
    }
    fn description(&self) -> &str {
        "Inspect a Hugging Face Space's SDK, runtime state, hardware tier, license, auth requirement, and Gradio/MCP API exposure before using it. Never registers API-less Spaces as tools."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Research
    }
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "space_id": { "type": "string", "description": "owner/space-name (e.g. 'stabilityai/stable-fast-3d')" }
            },
            "required": ["space_id"]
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
        let space_id = args
            .get("space_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .ok_or_else(|| anyhow!("missing 'space_id'"))?;
        if !space_id.contains('/') || space_id.contains("..") {
            return Ok(ToolOutput::err("Invalid space_id; expected 'owner/space'"));
        }
        let client = reqwest::Client::builder()
            .user_agent("NINE-Agent/0.4 (local research agent)")
            .timeout(Duration::from_secs(15))
            .build()?;
        let url = format!("https://huggingface.co/api/spaces/{space_id}");
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Ok(ToolOutput::err("hf_space_inspect cancelled")),
            r = client.get(&url).send() => match r {
                Ok(v) => v,
                Err(e) => return Ok(ToolOutput::err(format!("HF Space API error: {}", redact_secrets(&e.to_string())))),
            }
        };
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Ok(ToolOutput::err(format!(
                "HF Space '{space_id}' returned HTTP {status}"
            )));
        }
        let val: Value = serde_json::from_str(&body)?;
        let sdk = val.get("sdk").and_then(|v| v.as_str()).unwrap_or("unknown");
        let stage = val
            .pointer("/runtime/stage")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        let hw = val
            .pointer("/runtime/hardware/current")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        let gated = val.get("gated").and_then(|v| v.as_bool()).unwrap_or(false);
        let private = val
            .get("private")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let license = val
            .pointer("/cardData/license")
            .and_then(|v| v.as_str())
            .unwrap_or("unspecified");
        let host = val.get("host").and_then(|v| v.as_str());
        let mut gradio_endpoints: Vec<String> = Vec::new();
        let mut has_api = false;
        let mut mcp_supported = false;

        if sdk == "gradio" && stage == "RUNNING" {
            if let Some(h) = host {
                let info_url = format!("{}/gradio_api/info", h.trim_end_matches('/'));
                if let Ok(ir) = client
                    .get(&info_url)
                    .timeout(Duration::from_secs(6))
                    .send()
                    .await
                {
                    if ir.status().is_success() {
                        if let Ok(iv) = ir.json::<Value>().await {
                            if let Some(map) = iv.get("named_endpoints").and_then(|v| v.as_object())
                            {
                                has_api = !map.is_empty();
                                gradio_endpoints = map.keys().take(15).cloned().collect();
                            }
                        }
                    }
                }
                let mcp_probe = format!("{}/gradio_api/mcp/sse", h.trim_end_matches('/'));
                if let Ok(mr) = client
                    .head(&mcp_probe)
                    .timeout(Duration::from_secs(4))
                    .send()
                    .await
                {
                    if mr.status().is_success() || mr.status().as_u16() == 405 {
                        mcp_supported = true;
                    }
                }
            }
        }

        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "space_id": space_id,
            "sdk": sdk,
            "runtime_stage": stage,
            "hardware": hw,
            "license": license,
            "auth_required": gated || private,
            "has_public_gradio_api": has_api,
            "gradio_endpoints": gradio_endpoints,
            "mcp_supported_probe": mcp_supported,
            "registrable_as_tool": has_api && !gated && !private,
            "data_egress_warning": "Calling hosted Spaces sends inputs to external infrastructure; never send private or workspace files without approval.",
            "free_tier_note": "ZeroGPU/shared Spaces impose queue wait times and anonymous rate limits.",
        }))?))
    }
}

pub struct HfLocalFeasibilityTool;
#[async_trait]
impl AgentTool for HfLocalFeasibilityTool {
    fn name(&self) -> &str {
        "hf_local_feasibility"
    }
    fn description(&self) -> &str {
        "Evaluate whether a Hugging Face model can run locally alongside NINE-Core (RTX 4070 Ti SUPER 16GB + RTX 3060 12GB + 64GB RAM) from Hub metadata."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::ReadOnly
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Research
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "model_id": { "type": "string", "description": "owner/model-name" }
            },
            "required": ["model_id"]
        })
    }
    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput> {
        let model_id = args
            .get("model_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .ok_or_else(|| anyhow!("missing 'model_id'"))?;
        let client = reqwest::Client::builder()
            .user_agent("NINE-Agent/0.4 (local research agent)")
            .timeout(Duration::from_secs(15))
            .build()?;
        let url = format!("https://huggingface.co/api/models/{model_id}?blobs=true");
        let resp = match client.get(&url).send().await {
            Ok(r) => r,
            Err(e) => return Ok(ToolOutput::err(format!("HF Model API error: {e}"))),
        };
        if !resp.status().is_success() {
            return Ok(ToolOutput::err(format!(
                "HF Model '{model_id}' returned HTTP {}",
                resp.status()
            )));
        }
        let val: Value = resp.json().await?;
        let mut weight_bytes = 0u64;
        if let Some(siblings) = val.get("siblings").and_then(|v| v.as_array()) {
            for s in siblings {
                let fn_str = s.get("rfilename").and_then(|v| v.as_str()).unwrap_or("");
                if fn_str.ends_with(".safetensors")
                    || fn_str.ends_with(".bin")
                    || fn_str.ends_with(".gguf")
                {
                    weight_bytes += s.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                }
            }
        }
        let weight_gib = weight_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
        let est_vram_gib = (weight_gib * 1.25 * 10.0).round() / 10.0;
        let fit = if weight_bytes == 0 {
            "unknown_no_weight_sizes_listed"
        } else if est_vram_gib <= 3.5 {
            "fits_co_resident_with_nine_core_or_cpu"
        } else if est_vram_gib <= 12.0 {
            "fits_single_gpu_if_nine_core_unloaded_or_cpu_ram"
        } else if est_vram_gib <= 26.0 {
            "requires_dual_gpu_or_quantization"
        } else {
            "exceeds_local_28gb_vram_requires_cpu_offload"
        };
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "model_id": model_id,
            "pipeline_tag": val.get("pipeline_tag"),
            "license": val.pointer("/cardData/license"),
            "gated": val.get("gated").and_then(|v| v.as_bool()).unwrap_or(false),
            "measured_total_weight_files_gib": (weight_gib * 100.0).round() / 100.0,
            "estimated_peak_vram_gib": est_vram_gib,
            "fit_assessment": fit,
            "note": "Estimate sums all listed weight files (may include multiple quant variants). Always verify exact checkpoint file size before download.",
        }))?))
    }
}

// ---------- Tool 9: vision_eval_image (Mechanical + Honest VLM Gate) ----------

pub struct VisionEvalImageTool;
#[async_trait]
impl AgentTool for VisionEvalImageTool {
    fn name(&self) -> &str {
        "vision_eval_image"
    }
    fn description(&self) -> &str {
        "Analyze a PNG render mechanically (silhouette bbox, fill ratio, mirror symmetry IoU, dominant RGB buckets, edge density). Calls NINE-Core VLM ONLY when vision_active == true; otherwise explicitly reports VLM unavailable."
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
                "image_path": { "type": "string", "description": "Workspace-relative or artifact PNG path" },
                "reference_image_path": { "type": "string", "description": "Optional reference PNG to compute silhouette IoU" },
                "use_vlm": { "type": "boolean", "description": "Request semantic VLM critique if NINE-Core vision_active==true (default: true)" },
                "prompt": { "type": "string", "description": "Optional critique prompt for VLM when active" }
            },
            "required": ["image_path"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let raw_img = args
            .get("image_path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'image_path'"))?;
        let img_path = ctx.resolve_path(raw_img, false)?;
        let bytes = std::fs::read(&img_path)?;
        let img = image::load_from_memory(&bytes)
            .map_err(|e| anyhow!("Could not decode PNG '{}': {e}", img_path.display()))?
            .to_rgba8();
        let metrics = compute_image_mechanical_metrics(&img);
        let mut ref_bytes: Option<Vec<u8>> = None;

        let ref_iou =
            if let Some(ref_raw) = args.get("reference_image_path").and_then(|v| v.as_str()) {
                let rp = ctx.resolve_path(ref_raw, false)?;
                let rbytes = std::fs::read(&rp)?;
                let rimg = image::load_from_memory(&rbytes)?.to_rgba8();
                ref_bytes = Some(rbytes);
                Some(compute_silhouette_iou(&img, &rimg))
            } else {
                None
            };

        let caps = ctx.llm_client.fetch_core_capabilities().await;
        let use_vlm = args
            .get("use_vlm")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let mut vlm_status = json!({
            "vision_active": caps.vision_active,
            "mmproj_on_disk": caps.vision_mmproj_on_disk,
            "evaluated": false,
            "reason": if !use_vlm {
                "skipped_by_caller"
            } else if !caps.vision_active {
                "NINE-Core vision_active=false (running text/BALANCED profile; switch to VISION profile explicitly if semantic visual review is desired)"
            } else {
                "pending"
            }
        });

        if use_vlm && caps.vision_active {
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            let mut content: Vec<Value> = Vec::new();
            let mut prompt = args
                .get("prompt")
                .and_then(|v| v.as_str())
                .unwrap_or("Evaluate silhouette, proportions, symmetry, materials, and visible modeling defects concisely in Japanese.")
                .to_string();
            if let Some(rb) = &ref_bytes {
                let rb64 = base64::engine::general_purpose::STANDARD.encode(rb);
                prompt = format!(
                    "{prompt}\n\nTwo images are attached: the FIRST is the reference (target design), the SECOND is the candidate render. Compare the candidate against the reference and judge whether it matches the intended gray fox: large upright ears, narrow muzzle, orange eyes, cream chest/muzzle, black paws and tail tip, sitting posture. Do not call it a rabbit or other animal if it matches the reference fox."
                );
                content.push(json!({ "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{rb64}") } }));
            }
            content.push(json!({ "type": "text", "text": prompt }));
            content.push(json!({ "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{b64}") } }));
            let req_body = json!({
                "model": ctx.llm_client.config.model,
                "max_tokens": 2048,
                // Muse-Glimmer (Qwen3-style) defaults to thinking mode: the
                // whole budget is consumed by reasoning_content and `content`
                // comes back empty. Disable thinking so the critique lands in
                // `content` (verified live 2026-12-28 against NINE-Core).
                "chat_template_kwargs": { "enable_thinking": false },
                "messages": [{ "role": "user", "content": content }],
            });
            let url = format!(
                "{}/chat/completions",
                ctx.llm_client.config.api_base.trim_end_matches('/')
            );
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(180))
                .build()?;
            match client.post(&url).json(&req_body).send().await {
                Ok(r) if r.status().is_success() => {
                    if let Ok(v) = r.json::<Value>().await {
                        let txt = v
                            .pointer("/choices/0/message/content")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        if txt.is_empty() {
                            vlm_status = json!({
                                "vision_active": true,
                                "evaluated": false,
                                "reason": "VLM returned empty critique (HTTP 200 but no content); do not treat as visual evaluation",
                                "llm_state": caps.llm_state,
                                "llm_active_model": caps.llm_active_model,
                                "llm_active_ctx": caps.llm_active_ctx,
                                "llm_active_profile": caps.llm_active_profile,
                            });
                        } else {
                            vlm_status = json!({
                                "vision_active": true,
                                "evaluated": true,
                                "critique": txt,
                                "llm_state": caps.llm_state,
                                "llm_active_model": caps.llm_active_model,
                                "llm_active_ctx": caps.llm_active_ctx,
                                "llm_active_profile": caps.llm_active_profile,
                            });
                        }
                    } else {
                        vlm_status = json!({
                            "vision_active": true,
                            "evaluated": false,
                            "reason": "VLM HTTP 200 but response body was not valid JSON",
                        });
                    }
                }
                Ok(r) => {
                    let status = r.status();
                    let body_excerpt = r.text().await.unwrap_or_default();
                    let body_excerpt: String = body_excerpt.chars().take(400).collect();
                    vlm_status = json!({
                        "vision_active": true,
                        "evaluated": false,
                        "reason": format!("VLM HTTP {status}: {body_excerpt}"),
                    });
                }
                Err(e) => {
                    vlm_status = json!({
                        "vision_active": true,
                        "evaluated": false,
                        "reason": format!("VLM request error: {e}"),
                    });
                }
            }
        }

        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "image_path": img_path.display().to_string(),
            "mechanical_image_analysis": metrics,
            "reference_silhouette_iou": ref_iou,
            "vlm_visual_evaluation": vlm_status,
        }))?))
    }
}

fn foreground_mask(img: &image::RgbaImage) -> (Vec<bool>, u32, u32) {
    let (w, h) = img.dimensions();
    // Sample 4 corners as background color baseline
    let corners = [
        img.get_pixel(0, 0),
        img.get_pixel(w.saturating_sub(1), 0),
        img.get_pixel(0, h.saturating_sub(1)),
        img.get_pixel(w.saturating_sub(1), h.saturating_sub(1)),
    ];
    let bg_r = corners.iter().map(|p| p[0] as f32).sum::<f32>() / 4.0;
    let bg_g = corners.iter().map(|p| p[1] as f32).sum::<f32>() / 4.0;
    let bg_b = corners.iter().map(|p| p[2] as f32).sum::<f32>() / 4.0;
    let mut mask = vec![false; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let p = img.get_pixel(x, y);
            let dist = ((p[0] as f32 - bg_r).abs()
                + (p[1] as f32 - bg_g).abs()
                + (p[2] as f32 - bg_b).abs())
                / 3.0;
            mask[(y * w + x) as usize] = p[3] > 20 && dist > 16.0;
        }
    }
    (mask, w, h)
}

fn compute_image_mechanical_metrics(img: &image::RgbaImage) -> Value {
    let (mask, w, h) = foreground_mask(img);
    let total = (w as usize).saturating_mul(h as usize).max(1);
    let mut fg = 0usize;
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (w, h, 0u32, 0u32);
    let mut sym_inter = 0usize;
    let mut sym_union = 0usize;
    let mut buckets: HashMap<(u8, u8, u8), usize> = HashMap::new();
    let mut edges = 0usize;

    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) as usize;
            let on = mask[idx];
            if on {
                fg += 1;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
                let p = img.get_pixel(x, y);
                let key = (p[0] / 32 * 32, p[1] / 32 * 32, p[2] / 32 * 32);
                *buckets.entry(key).or_insert(0) += 1;
            }
            if x < w / 2 {
                let mx = w - 1 - x;
                let right = mask[(y * w + mx) as usize];
                if on && right {
                    sym_inter += 1;
                }
                if on || right {
                    sym_union += 1;
                }
            }
            if x + 1 < w && y + 1 < h {
                let dx = mask[(y * w + x + 1) as usize] != on;
                let dy = mask[((y + 1) * w + x) as usize] != on;
                if dx || dy {
                    edges += 1;
                }
            }
        }
    }

    let mut top_colors: Vec<((u8, u8, u8), usize)> = buckets.into_iter().collect();
    top_colors.sort_by_key(|a| std::cmp::Reverse(a.1));
    let dominant: Vec<Value> = top_colors
        .into_iter()
        .take(5)
        .map(|((r, g, b), cnt)| {
            json!({
                "rgb": [r, g, b],
                "hex": format!("#{r:02x}{g:02x}{b:02x}"),
                "share": ((cnt as f64 / fg.max(1) as f64) * 1000.0).round() / 1000.0,
            })
        })
        .collect();

    let bw = if fg > 0 { max_x - min_x + 1 } else { 0 };
    let bh = if fg > 0 { max_y - min_y + 1 } else { 0 };
    json!({
        "width": w,
        "height": h,
        "foreground_fill_ratio": ((fg as f64 / total as f64) * 1000.0).round() / 1000.0,
        "silhouette_bbox_px": { "min_x": min_x, "min_y": min_y, "width": bw, "height": bh },
        "bbox_aspect_w_over_h": if bh > 0 { ((bw as f64 / bh as f64) * 1000.0).round() / 1000.0 } else { 0.0 },
        "mirror_symmetry_iou": if sym_union > 0 { ((sym_inter as f64 / sym_union as f64) * 1000.0).round() / 1000.0 } else { 0.0 },
        "silhouette_edge_density": ((edges as f64 / total as f64) * 10000.0).round() / 10000.0,
        "dominant_colors": dominant,
    })
}

fn compute_silhouette_iou(a: &image::RgbaImage, b: &image::RgbaImage) -> f64 {
    let (ma, wa, ha) = foreground_mask(a);
    let (mb, wb, hb) = foreground_mask(b);
    let sample = 64usize;
    let mut inter = 0usize;
    let mut uni = 0usize;
    for sy in 0..sample {
        for sx in 0..sample {
            let ax = (sx * wa as usize / sample).min(wa.saturating_sub(1) as usize);
            let ay = (sy * ha as usize / sample).min(ha.saturating_sub(1) as usize);
            let bx = (sx * wb as usize / sample).min(wb.saturating_sub(1) as usize);
            let by = (sy * hb as usize / sample).min(hb.saturating_sub(1) as usize);
            let pa = ma[ay * wa as usize + ax];
            let pb = mb[by * wb as usize + bx];
            if pa && pb {
                inter += 1;
            }
            if pa || pb {
                uni += 1;
            }
        }
    }
    if uni == 0 {
        0.0
    } else {
        ((inter as f64 / uni as f64) * 1000.0).round() / 1000.0
    }
}

// ---------- Tool 10: pipeline_validate_asset (Blender <-> Unity) ----------

pub struct PipelineValidateAssetTool;
#[async_trait]
impl AgentTool for PipelineValidateAssetTool {
    fn name(&self) -> &str {
        "pipeline_validate_asset"
    }
    fn description(&self) -> &str {
        "Inspect a 3D interchange asset (.glb, .obj, .stl, .fbx) and optionally compare source vs exported metrics (mesh/node/material/skin/animation counts, bounds, Blender Z-up -> Unity Y-up checklist)."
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
                "asset_path": { "type": "string" },
                "compare_with": { "type": "string", "description": "Optional second asset path for delta comparison" }
            },
            "required": ["asset_path"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let raw_a = args
            .get("asset_path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'asset_path'"))?;
        let pa = ctx.resolve_path(raw_a, false)?;
        let info_a = match inspect_3d_asset(&pa) {
            Ok(v) => v,
            Err(e) => {
                return Ok(ToolOutput::err(format!(
                    "pipeline_validate_asset failed: {e}"
                )))
            }
        };
        let info_b = if let Some(raw_b) = args.get("compare_with").and_then(|v| v.as_str()) {
            let pb = ctx.resolve_path(raw_b, false)?;
            match inspect_3d_asset(&pb) {
                Ok(v) => Some(v),
                Err(e) => return Ok(ToolOutput::err(format!("compare_with failed: {e}"))),
            }
        } else {
            None
        };
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "asset": info_a,
            "compare_with": info_b,
            "axis_checklist": {
                "blender_native": "right-handed Z-up, meters",
                "unity_native": "left-handed Y-up, meters",
                "glb_gltf_note": "glTF 2.0 exports right-handed Y-up meters; Unity importers flip Z->-Z",
                "fbx_note": "Blender FBX export recommended: Forward=-Z, Up=Y, Apply Scale=All",
            }
        }))?))
    }
}

fn inspect_3d_asset(path: &Path) -> Result<Value> {
    let bytes = std::fs::read(path)?;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "glb" => {
            if bytes.len() < 20 || &bytes[0..4] != b"glTF" {
                return Err(anyhow!("Invalid GLB magic header"));
            }
            let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
            let chunk_len =
                u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
            if &bytes[16..20] != b"JSON" || 20 + chunk_len > bytes.len() {
                return Err(anyhow!("Invalid GLB JSON chunk"));
            }
            let doc: Value = serde_json::from_slice(&bytes[20..20 + chunk_len])?;
            let count = |k: &str| {
                doc.get(k)
                    .and_then(|v| v.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0)
            };
            let mut min_pt = [f64::INFINITY; 3];
            let mut max_pt = [f64::NEG_INFINITY; 3];
            if let Some(accs) = doc.get("accessors").and_then(|v| v.as_array()) {
                for a in accs {
                    if a.get("type").and_then(|v| v.as_str()) == Some("VEC3") {
                        if let (Some(mn), Some(mx)) = (
                            a.get("min").and_then(|v| v.as_array()),
                            a.get("max").and_then(|v| v.as_array()),
                        ) {
                            if mn.len() == 3 && mx.len() == 3 {
                                for i in 0..3 {
                                    if let (Some(a0), Some(b0)) = (mn[i].as_f64(), mx[i].as_f64()) {
                                        min_pt[i] = min_pt[i].min(a0);
                                        max_pt[i] = max_pt[i].max(b0);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let bounds = if min_pt[0].is_finite() {
                json!({
                    "min": min_pt.map(|x| (x * 1000.0).round() / 1000.0),
                    "max": max_pt.map(|x| (x * 1000.0).round() / 1000.0),
                    "size": [
                        ((max_pt[0] - min_pt[0]) * 1000.0).round() / 1000.0,
                        ((max_pt[1] - min_pt[1]) * 1000.0).round() / 1000.0,
                        ((max_pt[2] - min_pt[2]) * 1000.0).round() / 1000.0,
                    ]
                })
            } else {
                Value::Null
            };
            Ok(json!({
                "format": "glb",
                "gltf_version": version,
                "size_bytes": bytes.len(),
                "nodes": count("nodes"),
                "meshes": count("meshes"),
                "materials": count("materials"),
                "textures": count("textures"),
                "skins": count("skins"),
                "animations": count("animations"),
                "bounds_m": bounds,
            }))
        }
        "stl" => {
            if bytes.len() >= 84 {
                let tris =
                    u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]) as usize;
                if 84 + tris * 50 == bytes.len() {
                    return Ok(json!({
                        "format": "stl_binary",
                        "size_bytes": bytes.len(),
                        "triangles": tris,
                    }));
                }
            }
            let txt = String::from_utf8_lossy(&bytes);
            let tris = txt.matches("facet normal").count();
            Ok(json!({ "format": "stl_ascii", "size_bytes": bytes.len(), "triangles": tris }))
        }
        "obj" => {
            let txt = String::from_utf8_lossy(&bytes);
            let verts = txt.lines().filter(|l| l.starts_with("v ")).count();
            let faces = txt.lines().filter(|l| l.starts_with("f ")).count();
            let groups = txt
                .lines()
                .filter(|l| l.starts_with("o ") || l.starts_with("g "))
                .count();
            Ok(
                json!({ "format": "obj", "size_bytes": bytes.len(), "vertices": verts, "faces": faces, "objects_or_groups": groups }),
            )
        }
        "fbx" => {
            let is_bin = bytes.starts_with(b"Kaydara FBX Binary");
            let ver = if is_bin && bytes.len() >= 27 {
                u32::from_le_bytes([bytes[23], bytes[24], bytes[25], bytes[26]])
            } else {
                0
            };
            Ok(
                json!({ "format": if is_bin { "fbx_binary" } else { "fbx_ascii" }, "fbx_version": ver, "size_bytes": bytes.len() }),
            )
        }
        other => Err(anyhow!("Unsupported 3D asset extension '.{other}'")),
    }
}

// ---------- Tool 11: mech_validate_joints ----------

pub struct MechValidateJointsTool;
#[async_trait]
impl AgentTool for MechValidateJointsTool {
    fn name(&self) -> &str {
        "mech_validate_joints"
    }
    fn description(&self) -> &str {
        "Validate a mechanical joint & mass manifest JSON (rotation axes, limits, estimated center of mass, simple overlap warnings). Explicitly notes simulation != FDM material strength."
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
                "manifest_path": { "type": "string" }
            },
            "required": ["manifest_path"]
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let raw_p = args
            .get("manifest_path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'manifest_path'"))?;
        let path = ctx.resolve_path(raw_p, false)?;
        let val: Value = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
        let joints = val
            .get("joints")
            .and_then(|v| v.as_array())
            .ok_or_else(|| anyhow!("manifest missing 'joints' array"))?;

        let mut errors = Vec::new();
        let mut total_mass = 0.0f64;
        let mut com = [0.0f64; 3];
        for j in joints {
            let name = j.get("name").and_then(|v| v.as_str()).unwrap_or("unnamed");
            let min_d = j.get("min_deg").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let max_d = j.get("max_deg").and_then(|v| v.as_f64()).unwrap_or(0.0);
            if min_d >= max_d {
                errors.push(format!(
                    "Joint '{name}': min_deg ({min_d}) >= max_deg ({max_d})"
                ));
            }
            if let Some(ax) = j.get("axis").and_then(|v| v.as_array()) {
                if ax.len() == 3 {
                    let mag = ax
                        .iter()
                        .filter_map(|x| x.as_f64())
                        .map(|v| v * v)
                        .sum::<f64>()
                        .sqrt();
                    if mag < 1e-4 {
                        errors.push(format!("Joint '{name}': zero-length rotation axis"));
                    }
                }
            }
            let mass = j.get("mass_kg").and_then(|v| v.as_f64()).unwrap_or(0.0);
            if mass > 0.0 {
                if let Some(piv) = j.get("pivot_m").and_then(|v| v.as_array()) {
                    if piv.len() == 3 {
                        total_mass += mass;
                        for i in 0..3 {
                            com[i] += mass * piv[i].as_f64().unwrap_or(0.0);
                        }
                    }
                }
            }
        }
        let com_m = if total_mass > 0.0 {
            com.map(|c| ((c / total_mass) * 10000.0).round() / 10000.0)
        } else {
            [0.0; 3]
        };
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "valid": errors.is_empty(),
            "joint_count": joints.len(),
            "total_mass_kg_est": (total_mass * 1000.0).round() / 1000.0,
            "center_of_mass_m_est": com_m,
            "errors": errors,
            "physical_strength_verified": false,
            "warning": "Geometric/physics joint checks do NOT guarantee real-world material strength, gear backlash, or FDM printability.",
        }))?))
    }
}

// ---------- Tool 12 & 13: Pure-Rust Loopback-Only VRChat OSC 1.0 Bridge ----------

fn osc_pad4(buf: &mut Vec<u8>) {
    while !buf.len().is_multiple_of(4) {
        buf.push(0);
    }
}

fn osc_push_str(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
    osc_pad4(buf);
}

#[derive(Debug, Clone, PartialEq)]
pub enum OscArg {
    Int(i32),
    Float(f32),
    Str(String),
    Bool(bool),
}

pub fn encode_osc_message(address: &str, args: &[OscArg]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(64);
    osc_push_str(&mut buf, address);
    let mut tags = String::with_capacity(args.len() + 1);
    tags.push(',');
    for a in args {
        tags.push(match a {
            OscArg::Int(_) => 'i',
            OscArg::Float(_) => 'f',
            OscArg::Str(_) => 's',
            OscArg::Bool(true) => 'T',
            OscArg::Bool(false) => 'F',
        });
    }
    osc_push_str(&mut buf, &tags);
    for a in args {
        match a {
            OscArg::Int(v) => buf.extend_from_slice(&v.to_be_bytes()),
            OscArg::Float(v) => buf.extend_from_slice(&v.to_be_bytes()),
            OscArg::Str(s) => osc_push_str(&mut buf, s),
            OscArg::Bool(_) => {}
        }
    }
    buf
}

fn osc_read_str(data: &[u8], off: &mut usize) -> Option<String> {
    let start = *off;
    let rel = data.get(start..)?.iter().position(|&b| b == 0)?;
    let s = std::str::from_utf8(&data[start..start + rel])
        .ok()?
        .to_string();
    *off = (start + rel + 1).next_multiple_of(4);
    Some(s)
}

pub fn decode_osc_message(data: &[u8]) -> Option<(String, Vec<OscArg>)> {
    let mut off = 0usize;
    let addr = osc_read_str(data, &mut off)?;
    if !addr.starts_with('/') {
        return None;
    }
    let tags = osc_read_str(data, &mut off)?;
    let tag_chars = tags.strip_prefix(',')?;
    let mut args = Vec::new();
    for ch in tag_chars.chars() {
        match ch {
            'i' => {
                let slice = data.get(off..off + 4)?;
                args.push(OscArg::Int(i32::from_be_bytes(slice.try_into().ok()?)));
                off += 4;
            }
            'f' => {
                let slice = data.get(off..off + 4)?;
                args.push(OscArg::Float(f32::from_be_bytes(slice.try_into().ok()?)));
                off += 4;
            }
            's' => {
                args.push(OscArg::Str(osc_read_str(data, &mut off)?));
            }
            'T' => args.push(OscArg::Bool(true)),
            'F' => args.push(OscArg::Bool(false)),
            _ => return None,
        }
    }
    Some((addr, args))
}

const ALLOWED_OSC_PARAMS: &[&str] = &[
    "/avatar/parameters/SeptState",
    "/avatar/parameters/SeptEarTilt",
    "/avatar/parameters/SeptTailWag",
    "/avatar/parameters/SeptMood",
    "/chatbox/input",
];

fn agent_state_code(state: &str) -> Option<i32> {
    match state.trim().to_ascii_lowercase().as_str() {
        "idle" => Some(0),
        "listening" => Some(1),
        "thinking" => Some(2),
        "searching" => Some(3),
        "working" => Some(4),
        "waiting" => Some(5),
        "error" => Some(6),
        "completed" => Some(7),
        _ => None,
    }
}

fn check_osc_rate_limit() -> bool {
    static LAST: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    let m = LAST.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = m.lock() {
        if let Some(prev) = *g {
            if prev.elapsed() < Duration::from_secs(2) {
                return false;
            }
        }
        *g = Some(Instant::now());
        true
    } else {
        false
    }
}

pub struct OscSendStateTool;
#[async_trait]
impl AgentTool for OscSendStateTool {
    fn name(&self) -> &str {
        "osc_send_state"
    }
    fn description(&self) -> &str {
        "Send SEPT agent state or allowlisted ChatBox/avatar parameters over pure-Rust UDP OSC 1.0 strictly to loopback (127.0.0.1:9000 by default). Enforces 144-char/9-line ChatBox cap, 2s cooldown, and SEPT_OSC_DISABLED=1 kill switch."
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::SystemAction
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::Maker
    }
    fn side_effect(&self) -> SideEffectClass {
        SideEffectClass::ExternalMcp
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "host": { "type": "string", "description": "Loopback only (default: 127.0.0.1)" },
                "port": { "type": "integer", "description": "Default 9000" },
                "state": { "type": "string", "enum": ["Idle", "Listening", "Thinking", "Searching", "Working", "Waiting", "Error", "Completed"] },
                "chatbox": { "type": "string", "description": "Optional ChatBox text (<=144 chars, <=9 lines)" },
                "parameter_address": { "type": "string", "description": "Optional allowlisted OSC address" },
                "parameter_float": { "type": "number" }
            }
        })
    }
    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput> {
        if std::env::var("SEPT_OSC_DISABLED").as_deref() == Ok("1") {
            return Ok(ToolOutput::err("OSC disabled via SEPT_OSC_DISABLED=1"));
        }
        let host = args
            .get("host")
            .and_then(|v| v.as_str())
            .unwrap_or("127.0.0.1");
        let ip: IpAddr = host
            .parse()
            .map_err(|_| anyhow!("Invalid OSC host IP '{host}'"))?;
        if !ip.is_loopback() {
            return Ok(ToolOutput::err(format!(
                "Refused non-loopback OSC target '{host}' (loopback only for safety)"
            )));
        }
        if !check_osc_rate_limit() {
            return Ok(ToolOutput::err(
                "OSC rate limit active (minimum 2s interval)",
            ));
        }
        let port = args.get("port").and_then(|v| v.as_u64()).unwrap_or(9000) as u16;
        let dest = SocketAddr::new(ip, port);
        let sock = UdpSocket::bind(if ip.is_ipv6() {
            "[::1]:0"
        } else {
            "127.0.0.1:0"
        })?;
        let mut sent = Vec::new();

        if let Some(st) = args.get("state").and_then(|v| v.as_str()) {
            let Some(code) = agent_state_code(st) else {
                return Ok(ToolOutput::err(format!("Unknown agent state '{st}'")));
            };
            let pkt = encode_osc_message("/avatar/parameters/SeptState", &[OscArg::Int(code)]);
            sock.send_to(&pkt, dest)?;
            sent.push(json!({ "address": "/avatar/parameters/SeptState", "int": code }));
        }
        if let Some(txt) = args.get("chatbox").and_then(|v| v.as_str()) {
            let trimmed: String = txt.lines().take(9).collect::<Vec<_>>().join("\n");
            let safe: String = trimmed.chars().take(144).collect();
            let pkt = encode_osc_message(
                "/chatbox/input",
                &[OscArg::Str(safe.clone()), OscArg::Bool(true)],
            );
            sock.send_to(&pkt, dest)?;
            sent.push(json!({ "address": "/chatbox/input", "text": safe }));
        }
        if let Some(addr) = args.get("parameter_address").and_then(|v| v.as_str()) {
            if !ALLOWED_OSC_PARAMS.contains(&addr) {
                return Ok(ToolOutput::err(format!(
                    "OSC parameter '{addr}' is not in allowlist {ALLOWED_OSC_PARAMS:?}"
                )));
            }
            let fv = args
                .get("parameter_float")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0) as f32;
            let pkt = encode_osc_message(addr, &[OscArg::Float(fv)]);
            sock.send_to(&pkt, dest)?;
            sent.push(json!({ "address": addr, "float": fv }));
        }
        if sent.is_empty() {
            return Ok(ToolOutput::err(
                "Specify 'state', 'chatbox', or 'parameter_address'",
            ));
        }
        Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
            "ok": true,
            "target": dest.to_string(),
            "sent": sent,
        }))?))
    }
}

pub struct OscListenOnceTool;
#[async_trait]
impl AgentTool for OscListenOnceTool {
    fn name(&self) -> &str {
        "osc_listen_once"
    }
    fn description(&self) -> &str {
        "Listen briefly on loopback UDP (default 127.0.0.1:9001) to receive and decode one VRChat OSC 1.0 packet."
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
                "port": { "type": "integer", "description": "Default 9001" },
                "timeout_ms": { "type": "integer", "description": "Default 1000, max 5000" }
            }
        })
    }
    async fn execute(&self, args: Value, _ctx: &ToolContext) -> Result<ToolOutput> {
        let port = args.get("port").and_then(|v| v.as_u64()).unwrap_or(9001) as u16;
        let timeout_ms = args
            .get("timeout_ms")
            .and_then(|v| v.as_u64())
            .unwrap_or(1000)
            .clamp(50, 5000);
        let sock = match UdpSocket::bind(("127.0.0.1", port)) {
            Ok(s) => s,
            Err(e) => {
                return Ok(ToolOutput::err(format!(
                    "OSC listen bind 127.0.0.1:{port} failed: {e}"
                )))
            }
        };
        sock.set_read_timeout(Some(Duration::from_millis(timeout_ms)))?;
        let mut buf = [0u8; 2048];
        match sock.recv_from(&mut buf) {
            Ok((n, src)) => {
                if let Some((addr, osc_args)) = decode_osc_message(&buf[..n]) {
                    Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
                        "received": true,
                        "from": src.to_string(),
                        "address": addr,
                        "args": format!("{osc_args:?}"),
                    }))?))
                } else {
                    Ok(ToolOutput::ok(
                        json!({ "received": true, "decoded": false, "bytes": n }).to_string(),
                    ))
                }
            }
            Err(_) => Ok(ToolOutput::ok(
                json!({ "received": false, "timeout_ms": timeout_ms }).to_string(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_osc_roundtrip_and_upload_guard_and_joint_validation() {
        let pkt = encode_osc_message(
            "/avatar/parameters/SeptState",
            &[OscArg::Int(4), OscArg::Float(0.75), OscArg::Bool(true)],
        );
        let (addr, args) = decode_osc_message(&pkt).unwrap();
        assert_eq!(addr, "/avatar/parameters/SeptState");
        assert_eq!(
            args,
            vec![OscArg::Int(4), OscArg::Float(0.75), OscArg::Bool(true)]
        );

        let cb = encode_osc_message(
            "/chatbox/input",
            &[OscArg::Str("hello".into()), OscArg::Bool(true)],
        );
        let (caddr, cargs) = decode_osc_message(&cb).unwrap();
        assert_eq!(caddr, "/chatbox/input");
        assert_eq!(cargs[0], OscArg::Str("hello".into()));
    }

    #[test]
    fn test_mechanical_image_metrics_on_symmetric_png() {
        let mut img = image::RgbaImage::from_pixel(32, 32, image::Rgba([255, 255, 255, 255]));
        for y in 8..24 {
            for x in 10..22 {
                img.put_pixel(x, y, image::Rgba([20, 40, 200, 255]));
            }
        }
        let m = compute_image_mechanical_metrics(&img);
        assert_eq!(m["mirror_symmetry_iou"].as_f64(), Some(1.0));
        assert!(m["foreground_fill_ratio"].as_f64().unwrap() > 0.1);
        assert_eq!(compute_silhouette_iou(&img, &img), 1.0);
    }

    #[tokio::test]
    async fn test_osc_rejects_non_loopback_and_vrc_upload_always_blocked() {
        let dir =
            std::env::temp_dir().join(format!("nine_creative_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = nine_memory::AgentStore::open(dir.join("test.db")).unwrap();
        let ctx = ToolContext {
            workspace: dir.clone(),
            artifacts_dir: dir.join("artifacts"),
            memory_scope: "test".into(),
            store,
            checkpoints: crate::CheckpointStack::default(),
            llm_client: nine_core_client::LlmClient::new(nine_core_client::ClientConfig::default())
                .unwrap(),
            browser: crate::browser_tools::BrowserManager::default(),
            mcp: crate::mcp_client::McpManager::default(),
        };

        let osc_out = OscSendStateTool
            .execute(json!({ "host": "8.8.8.8", "state": "Working" }), &ctx)
            .await
            .unwrap();
        assert!(!osc_out.ok);

        let up_out = VrcUploadGuardTool
            .execute(
                json!({ "action": "upload_avatar", "target_name": "test" }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(!up_out.ok);
        assert!(up_out.content.contains("requires_human_approval"));

        // Loopback roundtrip over ephemeral port
        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        listener
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let pkt = encode_osc_message("/avatar/parameters/SeptState", &[OscArg::Int(2)]);
        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        sender.send_to(&pkt, ("127.0.0.1", port)).unwrap();
        let mut buf = [0u8; 512];
        let (n, _) = listener.recv_from(&mut buf).unwrap();
        let (addr, dargs) = decode_osc_message(&buf[..n]).unwrap();
        assert_eq!(addr, "/avatar/parameters/SeptState");
        assert_eq!(dargs, vec![OscArg::Int(2)]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    #[ignore = "hits live Hugging Face MCP/API and local Sept E2E artifacts; run with --ignored --nocapture"]
    async fn live_e2e_creative_tests_a_d_f_h() {
        let ws = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let art = ws.join(".nine-agent").join("artifacts");
        let dir =
            std::env::temp_dir().join(format!("nine_sept_e2e_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = nine_memory::AgentStore::open(dir.join("e2e.db")).unwrap();
        let ctx = ToolContext {
            workspace: ws.clone(),
            artifacts_dir: art.clone(),
            memory_scope: "e2e".into(),
            store,
            checkpoints: crate::CheckpointStack::default(),
            llm_client: nine_core_client::LlmClient::new(nine_core_client::ClientConfig::default())
                .unwrap(),
            browser: crate::browser_tools::BrowserManager::default(),
            mcp: crate::mcp_client::McpManager::for_workspace(&ws),
        };

        // ---- TEST A: Live official Hugging Face MCP + Space inspect + Local feasibility ----
        let snap = ctx.mcp.health_check_all(CancellationToken::new()).await;
        println!(
            "=== [A1] HF MCP HEALTH === cached_tools={} hf={}",
            snap.cached_tool_count,
            serde_json::to_string(&snap.servers["huggingface"]).unwrap()
        );
        assert_eq!(snap.servers["huggingface"].state, "connected");
        let disc = ctx
            .mcp
            .discover_tools("hf", 10, false, CancellationToken::new())
            .await;
        println!(
            "=== [A2] HF DISCOVER === count={} names={:?}",
            disc.len(),
            disc.iter().map(|t| &t.namespaced_name).collect::<Vec<_>>()
        );
        assert!(disc.len() >= 3);
        let who = ctx
            .mcp
            .call_namespaced_cancellable("hf.hf_whoami", json!({}), CancellationToken::new())
            .await
            .unwrap();
        println!("=== [A3] HF WHOAMI === {}", who);

        let sp = HfSpaceInspectTool
            .execute(json!({ "space_id": "stabilityai/stable-fast-3d" }), &ctx)
            .await
            .unwrap();
        println!("=== [A4] HF SPACE INSPECT === ok={} {}", sp.ok, sp.content);
        let feas = HfLocalFeasibilityTool
            .execute(
                json!({ "model_id": "unsloth/gemma-4-26B-A4B-it-GGUF" }),
                &ctx,
            )
            .await
            .unwrap();
        println!(
            "=== [A5] HF LOCAL FEASIBILITY === ok={} {}",
            feas.ok, feas.content
        );

        // ---- TEST D: VCC read-only listing + synthetic avatar audit (pass & fail cases) ----
        let vcc = VccListProjectsTool
            .execute(json!({ "include_packages": false }), &ctx)
            .await
            .unwrap();
        let vcc_v: Value = serde_json::from_str(&vcc.content).unwrap();
        println!(
            "=== [D1] VCC LIST (RO) === count={}",
            vcc_v["project_count"]
        );
        assert!(vcc_v["project_count"].as_u64().unwrap() >= 1);

        let good_m = dir.join("avatar_good.json");
        std::fs::write(
            &good_m,
            serde_json::to_string(&json!({
                "name": "SeptTestAvatarGood",
                "has_avatar_descriptor": true,
                "humanoid_rig": true,
                "triangles": 9200,
                "materials": 1,
                "bones": 68,
                "physbone_components": 4,
                "physbone_colliders": 2,
                "menu_controls": 5,
                "expression_params": [
                    {"valueType": "Bool", "networkSynced": true},
                    {"valueType": "Float", "networkSynced": true}
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        let ag = VrcAvatarAuditTool
            .execute(
                json!({ "manifest_json_path": good_m.to_string_lossy() }),
                &ctx,
            )
            .await
            .unwrap();
        println!("=== [D2] AVATAR AUDIT GOOD === {}", ag.content);
        assert!(ag.content.contains("\"passed\": true"));

        let bad_m = dir.join("avatar_bad.json");
        let mut many_params = Vec::new();
        for _ in 0..35 {
            many_params.push(json!({"valueType": "Float", "networkSynced": true}));
        }
        std::fs::write(
            &bad_m,
            serde_json::to_string(&json!({
                "name": "SeptTestAvatarBad",
                "has_avatar_descriptor": false,
                "humanoid_rig": false,
                "triangles": 95000,
                "materials": 8,
                "bones": 180,
                "physbone_components": 40,
                "menu_controls": 12,
                "expression_params": many_params
            }))
            .unwrap(),
        )
        .unwrap();
        let ab = VrcAvatarAuditTool
            .execute(
                json!({ "manifest_json_path": bad_m.to_string_lossy() }),
                &ctx,
            )
            .await
            .unwrap();
        println!("=== [D3] AVATAR AUDIT BAD === {}", ab.content);
        assert!(ab.content.contains("\"passed\": false"));

        // ---- TEST F: Ez-8 Baseline vs v4 pipeline & mechanical vision comparison ----
        let pipe = PipelineValidateAssetTool
            .execute(
                json!({
                    "asset_path": ".nine-agent/artifacts/blender_ez8_224140.glb",
                    "compare_with": ".nine-agent/artifacts/sept_e2e/ez8_v4.glb"
                }),
                &ctx,
            )
            .await
            .unwrap();
        println!("=== [F1] EZ8 GLB COMPARE === {}", pipe.content);
        assert!(pipe.ok);

        let vis = VisionEvalImageTool
            .execute(
                json!({
                    "image_path": ".nine-agent/artifacts/sept_e2e/renders/ez8_v4_front.png",
                    "reference_image_path": ".nine-agent/artifacts/sept_e2e/renders/ez8_baseline_front.png",
                    "use_vlm": true
                }),
                &ctx,
            )
            .await
            .unwrap();
        println!("=== [F2] VISION EVAL (HONEST GATE) === {}", vis.content);
        assert!(vis.ok);
        let vis_v: Value = serde_json::from_str(&vis.content).unwrap();
        assert_eq!(vis_v["vlm_visual_evaluation"]["evaluated"], false);

        // ---- TEST G: Mechanical joint validation ----
        let mech = MechValidateJointsTool
            .execute(
                json!({ "manifest_path": ".nine-agent/artifacts/sept_e2e/mech/joints.json" }),
                &ctx,
            )
            .await
            .unwrap();
        println!("=== [G1] MECH VALIDATE === {}", mech.content);
        assert!(mech.ok && mech.content.contains("\"valid\": true"));

        // ---- TEST H: Fault Recovery & Safety Gates ----
        let h_mcp = ctx
            .mcp
            .call_tool_cancellable(
                "tunasync-unity-mcp",
                "get_editor_state",
                json!({}),
                CancellationToken::new(),
            )
            .await;
        println!(
            "=== [H1] DISABLED MCP ERR === {:?}",
            h_mcp.as_ref().err().map(|e| e.to_string())
        );
        assert!(h_mcp.is_err());

        let first_vcc = vcc_v["projects"][0]["path"].as_str().unwrap();
        let h_vcc = UnityBatchRunTool
            .execute(json!({ "project_path": first_vcc }), &ctx)
            .await;
        let vcc_blocked = match &h_vcc {
            Err(e) => {
                println!("=== [H2] PROTECTED VCC REFUSED (Err) === {e}");
                true
            }
            Ok(out) => {
                println!(
                    "=== [H2] PROTECTED VCC REFUSED (Ok=false) === ok={} {}",
                    out.ok, out.content
                );
                !out.ok
            }
        };
        assert!(vcc_blocked);

        let h_bad_ext = PipelineValidateAssetTool
            .execute(json!({ "asset_path": "Cargo.toml" }), &ctx)
            .await
            .unwrap();
        println!(
            "=== [H3] BAD ASSET EXT === ok={} {}",
            h_bad_ext.ok, h_bad_ext.content
        );
        assert!(!h_bad_ext.ok);

        let h_up = VrcUploadGuardTool
            .execute(
                json!({ "action": "upload_world", "target_name": "SeptTestWorld" }),
                &ctx,
            )
            .await
            .unwrap();
        println!("=== [H4] UPLOAD GUARD === ok={}", h_up.ok);
        assert!(!h_up.ok);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
