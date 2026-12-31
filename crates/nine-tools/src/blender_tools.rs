//! Native Rust Headless Blender 3D Scene Agent Tools (`ToolCategory::Maker`).
//!
//! Clean-room MIT-licensed implementation inspired by the Blender Agent workflow:
//! - Auto-discovers local Blender (`NINE_BLENDER_PATH`, `PATH`, Steam, Program Files, Scoop)
//! - Persists per-workspace `.blend` scenes in `<workspace>/.nine-agent/blender/<scene>.blend`
//!   with automatic `<scene>.prev.blend` rollback snapshots
//! - Executes `bpy` scene-building scripts with captured stdout/stderr, cancellation, and timeouts
//! - Performs evaluated-depsgraph `bmesh` geometry QA (`blender_validate_geometry`) and
//!   automated mesh repair (`blender_repair_geometry`)
//! - Renders stills (PNG) and animations (H.264 MP4) via Cycles CPU/GPU, EEVEE, or Workbench
//!   directly into `<workspace>/.nine-agent/artifacts/` for inline PC & Smartphone preview
//! - Exports `.glb`, `.stl`, `.ply`, `.obj`, and `.blend` files with download artifacts.

use crate::{AgentTool, ToolContext};
use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use chrono::Local;
use nine_protocol::{SideEffectClass, ToolCategory, ToolOutput, ToolRisk};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

const JSON_START_MARKER: &str = "__NINE_BLENDER_JSON_START__";
const JSON_END_MARKER: &str = "__NINE_BLENDER_JSON_END__";
const DEFAULT_EXEC_TIMEOUT_SECS: u64 = 180;
const DEFAULT_RENDER_TIMEOUT_SECS: u64 = 300;
const MAX_TIMEOUT_SECS: u64 = 900;

/// Locates an installed Blender executable across env overrides, PATH, and standard Windows paths.
pub fn find_blender_binary() -> Option<PathBuf> {
    for env_key in ["NINE_BLENDER_PATH", "BLENDER_PATH", "BLENDER_BIN"] {
        if let Ok(val) = std::env::var(env_key) {
            let p = PathBuf::from(val.trim().trim_matches('"'));
            if p.is_file() {
                return Some(p);
            }
        }
    }

    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in ["blender.exe", "blender"] {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    // Standard Program Files / LocalAppData versioned folders (prefer highest version first)
    let mut roots = vec![
        PathBuf::from(r"C:\Program Files\Blender Foundation"),
        PathBuf::from(r"C:\Program Files (x86)\Blender Foundation"),
    ];
    if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
        roots.push(PathBuf::from(local_app).join(r"Programs\Blender Foundation"));
    }
    for root in roots {
        if let Ok(rd) = std::fs::read_dir(root) {
            let mut subdirs: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            subdirs.sort();
            subdirs.reverse();
            for sub in subdirs {
                candidates.push(sub.join("blender.exe"));
            }
        }
    }

    // Steam & Scoop common install paths on Windows
    candidates.push(PathBuf::from(
        r"C:\Program Files (x86)\Steam\steamapps\common\Blender\blender.exe",
    ));
    candidates.push(PathBuf::from(
        r"C:\Program Files\Steam\steamapps\common\Blender\blender.exe",
    ));
    candidates.push(PathBuf::from(
        r"D:\SteamLibrary\steamapps\common\Blender\blender.exe",
    ));
    if let Ok(profile) = std::env::var("USERPROFILE") {
        candidates.push(PathBuf::from(profile).join(r"scoop\apps\blender\current\blender.exe"));
    }

    candidates.into_iter().find(|p| p.is_file())
}

pub fn sanitize_scene_name(raw: Option<&str>) -> String {
    let cleaned: String = raw
        .unwrap_or("default")
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(48)
        .collect();
    if cleaned.is_empty() {
        "default".to_string()
    } else {
        cleaned
    }
}

fn blender_scenes_dir(ctx: &ToolContext) -> PathBuf {
    ctx.workspace.join(".nine-agent").join("blender")
}

fn scene_blend_path(ctx: &ToolContext, scene: &str) -> PathBuf {
    blender_scenes_dir(ctx).join(format!("{scene}.blend"))
}

fn scene_prev_path(ctx: &ToolContext, scene: &str) -> PathBuf {
    blender_scenes_dir(ctx).join(format!("{scene}.prev.blend"))
}

fn backup_scene_if_exists(ctx: &ToolContext, scene: &str) -> Result<bool> {
    let cur = scene_blend_path(ctx, scene);
    if cur.is_file() {
        let prev = scene_prev_path(ctx, scene);
        if let Some(parent) = prev.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&cur, &prev)?;
        return Ok(true);
    }
    Ok(false)
}

fn extract_marked_json(stdout: &str) -> Option<Value> {
    let start = stdout.rfind(JSON_START_MARKER)?;
    let rest = &stdout[start + JSON_START_MARKER.len()..];
    let end = rest.find(JSON_END_MARKER)?;
    let body = rest[..end].trim();
    serde_json::from_str::<Value>(body).ok()
}

struct BlenderRunResult {
    exit_code: i32,
    stdout: String,
    stderr: String,
    payload: Option<Value>,
}

async fn run_blender_python(
    blender_bin: &Path,
    open_blend: Option<&Path>,
    python_source: &str,
    payload_json: &Value,
    timeout_secs: u64,
    cancel: CancellationToken,
) -> Result<BlenderRunResult> {
    let tmp_dir = std::env::temp_dir().join(format!(
        "nine_blender_{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    ));
    std::fs::create_dir_all(&tmp_dir)?;
    let script_path = tmp_dir.join("runner.py");
    let cfg_path = tmp_dir.join("payload.json");
    std::fs::write(&script_path, python_source)?;
    std::fs::write(&cfg_path, serde_json::to_vec_pretty(payload_json)?)?;

    let mut cmd = Command::new(blender_bin);
    cmd.arg("-b");
    if let Some(blend) = open_blend {
        cmd.arg(blend);
    } else {
        cmd.arg("--factory-startup");
    }
    cmd.arg("--python-exit-code")
        .arg("1")
        .arg("--python")
        .arg(&script_path)
        .arg("--")
        .arg(&cfg_path)
        .kill_on_drop(true)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    // W3: spawn suspended, assign to a kill-on-close Job Object, resume.
    // `_job_guard` must stay alive until the child is reaped below.
    let (mut child, _job_guard) = crate::proc_tree::spawn_suspended_tokio(cmd)
        .await
        .with_context(|| format!("Failed to spawn Blender at {}", blender_bin.display()))?;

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

    let clamped_timeout = timeout_secs.clamp(5, MAX_TIMEOUT_SECS);
    let status = tokio::select! {
        _ = cancel.cancelled() => {
            // W1: reap the tree before the child is dropped.
            let outcome = crate::proc_tree::reap_child_tree(&mut child).await;
            if !outcome.is_tree_reaped() {
                tracing::warn!(?outcome, "blender cancel: process tree may still be alive");
            }
            let _ = crate::proc_tree::await_drain_bounded(stdout_task, 3).await;
            let _ = crate::proc_tree::await_drain_bounded(stderr_task, 3).await;
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(anyhow!("Blender operation cancelled by user"));
        }
        res = tokio::time::timeout(Duration::from_secs(clamped_timeout), child.wait()) => {
            match res {
                Ok(Ok(s)) => s,
                Ok(Err(e)) => {
                    let _ = crate::proc_tree::await_drain_bounded(stdout_task, 3).await;
                    let _ = crate::proc_tree::await_drain_bounded(stderr_task, 3).await;
                    let _ = std::fs::remove_dir_all(&tmp_dir);
                    return Err(anyhow!("Blender process error: {e}"));
                }
                Err(_) => {
                    let outcome = crate::proc_tree::reap_child_tree(&mut child).await;
                    if !outcome.is_tree_reaped() {
                        tracing::warn!(?outcome, "blender timeout: process tree may still be alive");
                    }
                    let _ = crate::proc_tree::await_drain_bounded(stdout_task, 3).await;
                    let _ = crate::proc_tree::await_drain_bounded(stderr_task, 3).await;
                    let _ = std::fs::remove_dir_all(&tmp_dir);
                    return Err(anyhow!(
                        "Blender operation timed out after {clamped_timeout}s (process tree terminated)"
                    ));
                }
            }
        }
    };

    let output = std::process::Output {
        status,
        stdout: stdout_task.await.unwrap_or_default(),
        stderr: stderr_task.await.unwrap_or_default(),
    };

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let payload = extract_marked_json(&stdout);
    Ok(BlenderRunResult {
        exit_code: output.status.code().unwrap_or(-1),
        stdout,
        stderr,
        payload,
    })
}

fn require_blender() -> Result<PathBuf> {
    find_blender_binary().ok_or_else(|| {
        anyhow!(
            "Blender executable not found. Install Blender 4.x/5.x or set `NINE_BLENDER_PATH` to blender.exe."
        )
    })
}

fn tail_lines(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

// ---------- Embedded Clean-Room Blender Python Helpers ----------

const PY_SCENE_SUMMARY_HELPER: &str = r#"
import bpy, mathutils

def _scene_bounds():
    pts = []
    for obj in bpy.context.scene.objects:
        if obj.type in {'MESH', 'CURVE', 'FONT', 'SURFACE', 'META'} and obj.visible_get():
            for corner in obj.bound_box:
                pts.append(obj.matrix_world @ mathutils.Vector(corner))
    if not pts:
        return [0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0], 2.0
    lo = [min(p[i] for p in pts) for i in range(3)]
    hi = [max(p[i] for p in pts) for i in range(3)]
    center = [(lo[i] + hi[i]) * 0.5 for i in range(3)]
    diag = (mathutils.Vector(hi) - mathutils.Vector(lo)).length
    return [round(v, 4) for v in lo], [round(v, 4) for v in hi], [round(v, 4) for v in center], round(max(diag, 0.25), 4)

def _collect_scene_summary(detail_object=None):
    sc = bpy.context.scene
    objs = []
    for o in sc.objects:
        entry = {
            "name": o.name,
            "type": o.type,
            "location": [round(v, 4) for v in o.location],
            "dimensions_m": [round(v, 4) for v in o.dimensions],
            "scale": [round(v, 4) for v in o.scale],
            "visible": bool(o.visible_get()),
        }
        if o.type == 'MESH' and o.data is not None:
            entry["verts"] = len(o.data.vertices)
            entry["faces"] = len(o.data.polygons)
            entry["materials"] = [m.name for m in o.data.materials if m is not None]
            entry["modifiers"] = [m.type for m in o.modifiers]
        objs.append(entry)
    lo, hi, center, diag = _scene_bounds()
    res = {
        "blender_version": bpy.app.version_string,
        "render_engine": sc.render.engine,
        "frame_start": int(sc.frame_start),
        "frame_end": int(sc.frame_end),
        "fps": int(sc.render.fps),
        "active_camera": sc.camera.name if sc.camera else None,
        "collections": [c.name for c in bpy.data.collections],
        "object_count": len(objs),
        "bounds": {"min_m": lo, "max_m": hi, "center_m": center, "diagonal_m": diag},
        "objects": objs[:200],
    }
    if detail_object:
        obj = bpy.data.objects.get(detail_object)
        if obj is None:
            res["object_detail"] = {"error": f"Object '{detail_object}' not found"}
        else:
            det = {
                "name": obj.name,
                "type": obj.type,
                "location": [round(v, 5) for v in obj.location],
                "rotation_euler_rad": [round(v, 5) for v in obj.rotation_euler],
                "scale": [round(v, 5) for v in obj.scale],
                "dimensions_m": [round(v, 5) for v in obj.dimensions],
                "parent": obj.parent.name if obj.parent else None,
                "collections": [c.name for c in obj.users_collection],
                "modifiers": [{"name": m.name, "type": m.type} for m in obj.modifiers],
            }
            if obj.type == 'MESH' and obj.data is not None:
                det["verts"] = len(obj.data.vertices)
                det["edges"] = len(obj.data.edges)
                det["faces"] = len(obj.data.polygons)
                det["materials"] = [m.name for m in obj.data.materials if m is not None]
            if obj.animation_data and obj.animation_data.action:
                det["action"] = obj.animation_data.action.name
            res["object_detail"] = det
    return res
"#;

const PY_INFO_SCRIPT: &str = r#"
import json, sys
cfg_path = sys.argv[sys.argv.index("--") + 1]
with open(cfg_path, "r", encoding="utf-8") as f:
    cfg = json.load(f)
detail = cfg.get("object_name")
summary = _collect_scene_summary(detail)
print("__NINE_BLENDER_JSON_START__")
print(json.dumps({"ok": True, "summary": summary}, ensure_ascii=False))
print("__NINE_BLENDER_JSON_END__")
"#;

const PY_EXECUTE_SCRIPT: &str = r#"
import contextlib, io, json, os, sys, traceback
import bpy

cfg_path = sys.argv[sys.argv.index("--") + 1]
with open(cfg_path, "r", encoding="utf-8") as f:
    cfg = json.load(f)

if cfg.get("clear_default"):
    for obj in list(bpy.data.objects):
        bpy.data.objects.remove(obj, do_unlink=True)

buf_out = io.StringIO()
buf_err = io.StringIO()
ok = True
err_text = ""

ns = {"__name__": "__main__", "bpy": bpy}
try:
    with contextlib.redirect_stdout(buf_out), contextlib.redirect_stderr(buf_err):
        exec(compile(cfg["code"], "<blender_execute>", "exec"), ns, ns)
    save_path = cfg["save_path"]
    os.makedirs(os.path.dirname(save_path), exist_ok=True)
    bpy.ops.wm.save_as_mainfile(filepath=save_path)
except Exception:
    ok = False
    err_text = traceback.format_exc()

summary = _collect_scene_summary()
payload = {
    "ok": ok,
    "stdout": buf_out.getvalue()[-12000:],
    "stderr": buf_err.getvalue()[-8000:],
    "error": err_text[-8000:],
    "save_path": cfg["save_path"],
    "summary": summary,
}
print("__NINE_BLENDER_JSON_START__")
print(json.dumps(payload, ensure_ascii=False))
print("__NINE_BLENDER_JSON_END__")
if not ok:
    sys.exit(1)
"#;

const PY_VALIDATE_SCRIPT: &str = r#"
import json, sys
import bpy, bmesh

cfg_path = sys.argv[sys.argv.index("--") + 1]
with open(cfg_path, "r", encoding="utf-8") as f:
    cfg = json.load(f)

target = cfg.get("target", "all")
deps = bpy.context.evaluated_depsgraph_get()
mesh_objs = [
    o for o in bpy.context.scene.objects
    if o.type == 'MESH' and (target == 'all' or o.name == target)
]

MAX_DETAILED_OBJECTS = 250
DETAIL_VERT_BUDGET = 2_000_000
vert_budget = DETAIL_VERT_BUDGET
detailed = 0
skipped = 0
reports = {}
issues = []

for obj in mesh_objs:
    base_verts = len(obj.data.vertices)
    if target == 'all' and (detailed >= MAX_DETAILED_OBJECTS or base_verts > vert_budget):
        skipped += 1
        dims = [round(d, 5) for d in obj.dimensions]
        reports[obj.name] = {
            "verts": base_verts,
            "faces": len(obj.data.polygons),
            "dimensions_m": dims,
            "skipped_detail": True,
        }
        continue
    vert_budget -= base_verts
    detailed += 1

    eval_obj = obj.evaluated_get(deps)
    me = eval_obj.to_mesh()
    bm = bmesh.new()
    try:
        bm.from_mesh(me)
        bm.verts.ensure_lookup_table()
        bm.edges.ensure_lookup_table()
        bm.faces.ensure_lookup_table()

        wire_edges = 0
        boundary_edges = 0
        non_manifold_edges = 0
        inconsistent_winding = 0
        for e in bm.edges:
            nf = len(e.link_faces)
            if nf == 0:
                wire_edges += 1
            elif nf == 1:
                boundary_edges += 1
            elif nf > 2:
                non_manifold_edges += 1
            elif nf == 2:
                l0, l1 = e.link_loops[0], e.link_loops[1]
                if (l0.vert == e.verts[0]) == (l1.vert == e.verts[0]):
                    inconsistent_winding += 1

        non_manifold_verts = sum(1 for v in bm.verts if not v.is_manifold)
        loose_verts = sum(1 for v in bm.verts if not v.link_edges)
        degenerate_faces = sum(1 for f in bm.faces if f.calc_area() < 1e-9)
        ngons = sum(1 for f in bm.faces if len(f.verts) > 4)
        dup_map = bmesh.ops.find_doubles(bm, verts=bm.verts, dist=1e-5)["targetmap"]
        duplicate_verts = len(dup_map)

        face_count = len(bm.faces)
        is_watertight = (
            face_count > 0
            and boundary_edges == 0
            and wire_edges == 0
            and non_manifold_edges == 0
            and loose_verts == 0
        )
        is_manifold = is_watertight and non_manifold_verts == 0 and inconsistent_winding == 0

        sc = obj.scale
        unapplied_scale = any(abs(s - 1.0) > 1e-6 for s in sc)
        non_uniform_scale = abs(sc[0] - sc[1]) > 1e-6 or abs(sc[1] - sc[2]) > 1e-6
        dims_m = [round(d, 5) for d in obj.dimensions]
        dims_mm = [round(d * 1000.0, 2) for d in obj.dimensions]

        rep = {
            "verts": len(bm.verts),
            "edges": len(bm.edges),
            "faces": face_count,
            "ngons": ngons,
            "dimensions_m": dims_m,
            "dimensions_mm": dims_mm,
            "boundary_edges": boundary_edges,
            "wire_edges": wire_edges,
            "non_manifold_edges": non_manifold_edges,
            "non_manifold_verts": non_manifold_verts,
            "inconsistent_winding": inconsistent_winding,
            "loose_verts": loose_verts,
            "degenerate_faces": degenerate_faces,
            "duplicate_verts": duplicate_verts,
            "unapplied_scale": unapplied_scale,
            "non_uniform_scale": non_uniform_scale,
            "is_watertight": is_watertight,
            "is_manifold": is_manifold,
        }
        reports[obj.name] = rep
        obj_probs = []
        if not is_manifold:
            obj_probs.append(f"non-manifold (boundary={boundary_edges}, nm_edges={non_manifold_edges}, nm_verts={non_manifold_verts}, winding={inconsistent_winding})")
        if degenerate_faces > 0:
            obj_probs.append(f"degenerate_faces={degenerate_faces}")
        if duplicate_verts > 0:
            obj_probs.append(f"duplicate_verts={duplicate_verts}")
        if loose_verts > 0:
            obj_probs.append(f"loose_verts={loose_verts}")
        if unapplied_scale:
            obj_probs.append("unapplied_scale")
        if obj_probs:
            issues.append(f"{obj.name}: " + ", ".join(obj_probs))
    finally:
        bm.free()
        eval_obj.to_mesh_clear()

payload = {
    "ok": True,
    "target": target,
    "mesh_count": len(mesh_objs),
    "detailed_count": detailed,
    "skipped_count": skipped,
    "all_clean": len(issues) == 0,
    "issues": issues,
    "objects": reports,
}
print("__NINE_BLENDER_JSON_START__")
print(json.dumps(payload, ensure_ascii=False))
print("__NINE_BLENDER_JSON_END__")
"#;

const PY_REPAIR_SCRIPT: &str = r#"
import json, os, sys
import bpy, bmesh

cfg_path = sys.argv[sys.argv.index("--") + 1]
with open(cfg_path, "r", encoding="utf-8") as f:
    cfg = json.load(f)

target = cfg.get("target", "all")
ops = cfg.get("operations", ["apply_scale", "merge_doubles", "delete_loose", "dissolve_degenerate", "recalc_normals_outside"])
merge_dist = float(cfg.get("merge_distance", 1e-5))

mesh_objs = [
    o for o in bpy.context.scene.objects
    if o.type == 'MESH' and (target == 'all' or o.name == target)
]

results = {}
for obj in mesh_objs:
    before_v = len(obj.data.vertices)
    before_f = len(obj.data.polygons)
    applied = []

    if "apply_scale" in ops and any(abs(s - 1.0) > 1e-6 for s in obj.scale):
        bpy.ops.object.select_all(action='DESELECT')
        obj.select_set(True)
        bpy.context.view_layer.objects.active = obj
        bpy.ops.object.transform_apply(location=False, rotation=False, scale=True)
        applied.append("apply_scale")

    bm = bmesh.new()
    try:
        bm.from_mesh(obj.data)
        if "merge_doubles" in ops:
            bmesh.ops.remove_doubles(bm, verts=bm.verts, dist=merge_dist)
            applied.append("merge_doubles")
        if "delete_loose" in ops:
            loose_v = [v for v in bm.verts if not v.link_edges]
            loose_e = [e for e in bm.edges if not e.link_faces]
            if loose_e:
                bmesh.ops.delete(bm, geom=loose_e, context='EDGES')
            if loose_v:
                bmesh.ops.delete(bm, geom=loose_v, context='VERTS')
            applied.append("delete_loose")
        if "dissolve_degenerate" in ops:
            bmesh.ops.dissolve_degenerate(bm, dist=1e-6, edges=bm.edges)
            applied.append("dissolve_degenerate")
        if "fill_holes" in ops:
            open_edges = [e for e in bm.edges if len(e.link_faces) == 1]
            if open_edges:
                bmesh.ops.holes_fill(bm, edges=open_edges, sides=0)
            applied.append("fill_holes")
        if "triangulate_ngons" in ops:
            ngons = [f for f in bm.faces if len(f.verts) > 4]
            if ngons:
                bmesh.ops.triangulate(bm, faces=ngons)
            applied.append("triangulate_ngons")
        if "recalc_normals_outside" in ops:
            bmesh.ops.recalc_face_normals(bm, faces=bm.faces)
            applied.append("recalc_normals_outside")
        bm.to_mesh(obj.data)
        obj.data.update()
    finally:
        bm.free()

    results[obj.name] = {
        "operations": applied,
        "verts_before": before_v,
        "verts_after": len(obj.data.vertices),
        "faces_before": before_f,
        "faces_after": len(obj.data.polygons),
    }

save_path = cfg["save_path"]
os.makedirs(os.path.dirname(save_path), exist_ok=True)
bpy.ops.wm.save_as_mainfile(filepath=save_path)

print("__NINE_BLENDER_JSON_START__")
print(json.dumps({"ok": True, "repaired_count": len(results), "objects": results, "save_path": save_path}, ensure_ascii=False))
print("__NINE_BLENDER_JSON_END__")
"#;

const PY_RENDER_SCRIPT: &str = r#"
import glob, json, math, os, shutil, sys
import bpy, mathutils

cfg_path = sys.argv[sys.argv.index("--") + 1]
with open(cfg_path, "r", encoding="utf-8") as f:
    cfg = json.load(f)

sc = bpy.context.scene
out_path = cfg["out_path"]
engine_req = str(cfg.get("engine", "CYCLES_CPU")).upper()
mode = str(cfg.get("mode", "still")).lower()
samples = max(1, min(512, int(cfg.get("samples", 32))))
res_x = max(128, min(3840, int(cfg.get("width", 768))))
res_y = max(128, min(2160, int(cfg.get("height", 512))))
cam_mode = str(cfg.get("camera_mode", "scene")).lower()
azimuth = float(cfg.get("azimuth", 315.0))
elevation = max(-89.0, min(89.0, float(cfg.get("elevation", 28.0))))
zoom = max(0.2, min(5.0, float(cfg.get("zoom", 1.0))))
focal = max(10.0, min(250.0, float(cfg.get("focal", 50.0))))

sc.render.resolution_x = res_x
sc.render.resolution_y = res_y
sc.render.resolution_percentage = 100

# Configure render engine cleanly across Blender 4.x / 5.x
engine_used = engine_req
if engine_req == "CYCLES_GPU":
    sc.render.engine = "CYCLES"
    sc.cycles.samples = samples
    sc.cycles.use_denoising = True
    prefs = bpy.context.preferences.addons["cycles"].preferences
    gpu_ready = False
    for backend in ("OPTIX", "CUDA"):
        try:
            prefs.compute_device_type = backend
            prefs.refresh_devices()
            devs = [d for d in prefs.devices if d.type == backend]
            if devs:
                for d in prefs.devices:
                    d.use = (d.type == backend)
                sc.cycles.device = "GPU"
                engine_used = f"CYCLES_{backend}"
                gpu_ready = True
                break
        except Exception:
            pass
    if not gpu_ready:
        sc.cycles.device = "CPU"
        engine_used = "CYCLES_CPU_FALLBACK"
elif engine_req == "CYCLES_CPU":
    sc.render.engine = "CYCLES"
    sc.cycles.device = "CPU"
    sc.cycles.samples = samples
    sc.cycles.use_denoising = True
elif engine_req == "WORKBENCH":
    sc.render.engine = "BLENDER_WORKBENCH"
    sc.display.shading.light = "STUDIO"
    sc.display.shading.color_type = "MATERIAL"
else:
    # EEVEE identifier differs between Blender 4.2-4.5 (BLENDER_EEVEE_NEXT) and 5.x (BLENDER_EEVEE)
    avail = [e.identifier for e in bpy.types.RenderSettings.bl_rna.properties["engine"].enum_items]
    if "BLENDER_EEVEE" in avail:
        sc.render.engine = "BLENDER_EEVEE"
    elif "BLENDER_EEVEE_NEXT" in avail:
        sc.render.engine = "BLENDER_EEVEE_NEXT"
    else:
        sc.render.engine = "CYCLES"
        sc.cycles.device = "CPU"
    if hasattr(sc, "eevee") and hasattr(sc.eevee, "taa_render_samples"):
        sc.eevee.taa_render_samples = samples
    engine_used = sc.render.engine

# Compute scene bounds for smart camera framing
pts = []
for obj in sc.objects:
    if obj.type in {'MESH', 'CURVE', 'FONT', 'SURFACE', 'META'} and obj.visible_get():
        for corner in obj.bound_box:
            pts.append(obj.matrix_world @ mathutils.Vector(corner))
if pts:
    lo = mathutils.Vector((min(p[i] for p in pts) for i in range(3)))
    hi = mathutils.Vector((max(p[i] for p in pts) for i in range(3)))
    center = (lo + hi) * 0.5
    size = max((hi - lo).length, 0.5)
else:
    center = mathutils.Vector((0.0, 0.0, 0.0))
    size = 2.0

def _place_orbit_camera():
    az = math.radians(azimuth)
    el = math.radians(elevation)
    radius = (size * 1.55) / zoom + 0.35
    loc = mathutils.Vector((
        center.x + radius * math.cos(el) * math.cos(az),
        center.y + radius * math.cos(el) * math.sin(az),
        center.z + radius * math.sin(el),
    ))
    cam_obj = bpy.data.objects.get("NineOrbitCamera")
    if cam_obj is None or cam_obj.type != "CAMERA":
        cam_data = bpy.data.cameras.new("NineOrbitCamera")
        cam_obj = bpy.data.objects.new("NineOrbitCamera", cam_data)
        sc.collection.objects.link(cam_obj)
    cam_obj.location = loc
    cam_obj.data.lens = focal
    cam_obj.data.clip_end = max(100.0, size * 12.0)
    cam_obj.rotation_euler = (center - loc).to_track_quat("-Z", "Y").to_euler()
    sc.camera = cam_obj

if cam_mode == "orbit" or sc.camera is None:
    _place_orbit_camera()

# Ensure at least one light & neutral world so scenes never render pitch black
if not any(o.type == "LIGHT" for o in sc.objects):
    ldata = bpy.data.lights.new("NineKeyLight", type="SUN")
    ldata.energy = 3.0
    lobj = bpy.data.objects.new("NineKeyLight", ldata)
    lobj.rotation_euler = (math.radians(48), math.radians(15), math.radians(35))
    sc.collection.objects.link(lobj)

if sc.world is None:
    sc.world = bpy.data.worlds.new("NineWorld")
    sc.world.use_nodes = True
    bg = sc.world.node_tree.nodes.get("Background")
    if bg:
        bg.inputs[0].default_value = (0.08, 0.10, 0.14, 1.0)
        bg.inputs[1].default_value = 0.7

os.makedirs(os.path.dirname(out_path), exist_ok=True)
if mode == "anim":
    fps = int(cfg.get("fps", 0))
    f_start = int(cfg.get("frame_start", 0))
    f_end = int(cfg.get("frame_end", 0))
    if fps > 0:
        sc.render.fps = max(1, min(120, fps))
    if f_start > 0:
        sc.frame_start = f_start
    if f_end > 0:
        sc.frame_end = f_end
    if sc.frame_end <= sc.frame_start:
        sc.frame_end = sc.frame_start + max(sc.render.fps * 2, 24)
    if sc.frame_end - sc.frame_start + 1 > 300:
        sc.frame_end = sc.frame_start + 299
    if hasattr(sc.render.image_settings, "media_type"):
        sc.render.image_settings.media_type = "VIDEO"
    else:
        sc.render.image_settings.file_format = "FFMPEG"
    sc.render.ffmpeg.format = "MPEG4"
    sc.render.ffmpeg.codec = "H264"
    sc.render.ffmpeg.constant_rate_factor = "MEDIUM"
    sc.render.ffmpeg.audio_codec = "NONE"
    base_prefix = out_path[:-4] if out_path.lower().endswith(".mp4") else out_path
    sc.render.filepath = base_prefix
    bpy.ops.render.render(animation=True)
    if not os.path.exists(out_path):
        matches = sorted(glob.glob(base_prefix + "*.mp4"))
        if matches:
            shutil.move(matches[0], out_path)
else:
    sc.render.image_settings.file_format = "PNG"
    sc.render.filepath = out_path
    bpy.ops.render.render(write_still=True)

exists = os.path.isfile(out_path)
size_bytes = os.path.getsize(out_path) if exists else 0
print("__NINE_BLENDER_JSON_START__")
print(json.dumps({
    "ok": exists and size_bytes > 0,
    "out_path": out_path,
    "size_bytes": size_bytes,
    "engine_used": engine_used,
    "mode": mode,
    "resolution": [res_x, res_y],
    "samples": samples,
    "frame_range": [int(sc.frame_start), int(sc.frame_end)] if mode == "anim" else None,
}, ensure_ascii=False))
print("__NINE_BLENDER_JSON_END__")
if not (exists and size_bytes > 0):
    sys.exit(1)
"#;

const PY_EXPORT_SCRIPT: &str = r#"
import json, os, sys
import bpy

cfg_path = sys.argv[sys.argv.index("--") + 1]
with open(cfg_path, "r", encoding="utf-8") as f:
    cfg = json.load(f)

fmt = str(cfg["format"]).lower()
out_path = cfg["out_path"]
target = cfg.get("target")
os.makedirs(os.path.dirname(out_path), exist_ok=True)

use_selection = False
if target and target != "all":
    obj = bpy.data.objects.get(target)
    if obj is None:
        raise ValueError(f"Object '{target}' not found in scene")
    bpy.ops.object.select_all(action='DESELECT')
    obj.select_set(True)
    bpy.context.view_layer.objects.active = obj
    use_selection = True

if fmt == "glb":
    bpy.ops.export_scene.gltf(
        filepath=out_path,
        export_format='GLB',
        use_selection=use_selection,
        export_apply=True,
    )
elif fmt == "stl":
    if hasattr(bpy.ops.wm, "stl_export"):
        bpy.ops.wm.stl_export(filepath=out_path, export_selected_objects=use_selection, apply_modifiers=True)
    else:
        bpy.ops.export_mesh.stl(filepath=out_path, use_selection=use_selection, use_mesh_modifiers=True)
elif fmt == "ply":
    if hasattr(bpy.ops.wm, "ply_export"):
        bpy.ops.wm.ply_export(filepath=out_path, export_selected_objects=use_selection, apply_modifiers=True)
    else:
        bpy.ops.export_mesh.ply(filepath=out_path, use_selection=use_selection, use_mesh_modifiers=True)
elif fmt == "obj":
    if hasattr(bpy.ops.wm, "obj_export"):
        bpy.ops.wm.obj_export(filepath=out_path, export_selected_objects=use_selection, apply_modifiers=True)
    else:
        bpy.ops.export_scene.obj(filepath=out_path, use_selection=use_selection, use_mesh_modifiers=True)
elif fmt == "blend":
    bpy.ops.wm.save_as_mainfile(filepath=out_path, copy=True)
else:
    raise ValueError(f"Unsupported export format '{fmt}'")

exists = os.path.isfile(out_path)
size_bytes = os.path.getsize(out_path) if exists else 0
print("__NINE_BLENDER_JSON_START__")
print(json.dumps({
    "ok": exists and size_bytes > 0,
    "format": fmt,
    "out_path": out_path,
    "size_bytes": size_bytes,
    "target": target or "all",
}, ensure_ascii=False))
print("__NINE_BLENDER_JSON_END__")
if not (exists and size_bytes > 0):
    sys.exit(1)
"#;

// ---------- Tool Implementations ----------

pub struct BlenderInfoTool;
#[async_trait]
impl AgentTool for BlenderInfoTool {
    fn name(&self) -> &str {
        "blender_info"
    }
    fn description(&self) -> &str {
        "Detect local Blender installation, list saved workspace 3D scenes, and inspect objects/cameras/lights/bounds in a .blend scene."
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
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "scene": { "type": "string", "description": "Scene name (default: 'default')" },
                "inspect_scene": { "type": "boolean", "description": "Inspect objects & bounds inside the scene (default: true)" },
                "object_name": { "type": "string", "description": "Optional exact object name for detailed transform/modifier/material inspection" }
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
        let Some(bin) = find_blender_binary() else {
            return Ok(ToolOutput::err(
                "Blender executable not found on this machine. Install Blender 4.x/5.x or set NINE_BLENDER_PATH.",
            ));
        };
        let scene = sanitize_scene_name(args.get("scene").and_then(|v| v.as_str()));
        let inspect = args
            .get("inspect_scene")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let obj_name = args.get("object_name").and_then(|v| v.as_str());

        let scenes_dir = blender_scenes_dir(ctx);
        let mut saved_scenes = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&scenes_dir) {
            for ent in rd.flatten() {
                let name = ent.file_name().to_string_lossy().to_string();
                if name.ends_with(".blend") && !name.ends_with(".prev.blend") {
                    saved_scenes.push(name.trim_end_matches(".blend").to_string());
                }
            }
        }
        saved_scenes.sort();

        let blend_path = scene_blend_path(ctx, &scene);
        let scene_exists = blend_path.is_file();

        if !inspect {
            return Ok(ToolOutput::ok(serde_json::to_string_pretty(&json!({
                "blender_bin": bin,
                "scene": scene,
                "scene_exists": scene_exists,
                "saved_scenes": saved_scenes,
            }))?));
        }

        let src = format!("{PY_SCENE_SUMMARY_HELPER}\n{PY_INFO_SCRIPT}");
        let res = run_blender_python(
            &bin,
            if scene_exists {
                Some(blend_path.as_path())
            } else {
                None
            },
            &src,
            &json!({ "object_name": obj_name }),
            60,
            cancel,
        )
        .await?;

        if let Some(payload) = res.payload {
            let combined = json!({
                "blender_bin": bin,
                "scene": scene,
                "scene_exists": scene_exists,
                "saved_scenes": saved_scenes,
                "scene_summary": payload.get("summary").cloned().unwrap_or(Value::Null),
            });
            Ok(ToolOutput::ok(serde_json::to_string_pretty(&combined)?))
        } else {
            Ok(ToolOutput::err(format!(
                "Failed to inspect Blender scene (exit {}):\n{}",
                res.exit_code,
                tail_lines(&format!("{}\n{}", res.stdout, res.stderr), 25)
            )))
        }
    }
}

pub struct BlenderExecuteTool;
#[async_trait]
impl AgentTool for BlenderExecuteTool {
    fn name(&self) -> &str {
        "blender_execute"
    }
    fn description(&self) -> &str {
        "Run Python (`bpy`) code in headless Blender against a persistent workspace `.blend` scene to build or modify 3D models, materials, cameras, lights, and keyframe animations."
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
                "code": { "type": "string", "description": "Python bpy script to execute inside Blender" },
                "scene": { "type": "string", "description": "Persistent scene name (default: 'default')" },
                "reset": { "type": "boolean", "description": "Start from a clean startup scene instead of loading existing .blend (default: false)" },
                "clear_default": { "type": "boolean", "description": "Delete default Cube/Camera/Light before executing code (default: false)" },
                "timeout_secs": { "type": "integer", "description": "Execution timeout in seconds (default: 180)" }
            },
            "required": ["code"]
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
        let bin = require_blender()?;
        let code = args
            .get("code")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'code'"))?;
        let scene = sanitize_scene_name(args.get("scene").and_then(|v| v.as_str()));
        let reset = args.get("reset").and_then(|v| v.as_bool()).unwrap_or(false);
        let clear_default = args
            .get("clear_default")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let timeout_secs = args
            .get("timeout_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(DEFAULT_EXEC_TIMEOUT_SECS);

        let _ = backup_scene_if_exists(ctx, &scene)?;
        let save_path = scene_blend_path(ctx, &scene);
        if let Some(parent) = save_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let open_blend = if !reset && save_path.is_file() {
            Some(save_path.as_path())
        } else {
            None
        };

        let src = format!("{PY_SCENE_SUMMARY_HELPER}\n{PY_EXECUTE_SCRIPT}");
        let res = run_blender_python(
            &bin,
            open_blend,
            &src,
            &json!({
                "code": code,
                "clear_default": clear_default,
                "save_path": save_path,
            }),
            timeout_secs,
            cancel,
        )
        .await?;

        if let Some(payload) = res.payload {
            let ok = payload.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            let pretty = serde_json::to_string_pretty(&payload)?;
            if ok {
                Ok(ToolOutput::ok(pretty))
            } else {
                Ok(ToolOutput::err(pretty))
            }
        } else {
            Ok(ToolOutput::err(format!(
                "Blender script execution failed (exit {}):\n{}",
                res.exit_code,
                tail_lines(&format!("{}\n{}", res.stdout, res.stderr), 35)
            )))
        }
    }
}

pub struct BlenderValidateGeometryTool;
#[async_trait]
impl AgentTool for BlenderValidateGeometryTool {
    fn name(&self) -> &str {
        "blender_validate_geometry"
    }
    fn description(&self) -> &str {
        "Validate evaluated mesh geometry (with modifiers applied) in a Blender scene: checks watertightness, manifold edges/verts, normals winding, degenerate faces, duplicates, loose geometry, and unapplied scale."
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
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "scene": { "type": "string", "description": "Scene name (default: 'default')" },
                "target": { "type": "string", "description": "'all' or exact mesh object name (default: 'all')" }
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
        let bin = require_blender()?;
        let scene = sanitize_scene_name(args.get("scene").and_then(|v| v.as_str()));
        let target = args.get("target").and_then(|v| v.as_str()).unwrap_or("all");
        let blend_path = scene_blend_path(ctx, &scene);
        if !blend_path.is_file() {
            return Ok(ToolOutput::err(format!(
                "Scene '{scene}' does not exist yet. Run `blender_execute` first to create geometry."
            )));
        }
        let res = run_blender_python(
            &bin,
            Some(blend_path.as_path()),
            PY_VALIDATE_SCRIPT,
            &json!({ "target": target }),
            120,
            cancel,
        )
        .await?;

        if let Some(payload) = res.payload {
            Ok(ToolOutput::ok(serde_json::to_string_pretty(&payload)?))
        } else {
            Ok(ToolOutput::err(format!(
                "Geometry validation failed (exit {}):\n{}",
                res.exit_code,
                tail_lines(&format!("{}\n{}", res.stdout, res.stderr), 25)
            )))
        }
    }
}

pub struct BlenderRepairGeometryTool;
#[async_trait]
impl AgentTool for BlenderRepairGeometryTool {
    fn name(&self) -> &str {
        "blender_repair_geometry"
    }
    fn description(&self) -> &str {
        "Automatically repair mesh defects in a Blender scene (apply_scale, merge_doubles, delete_loose, dissolve_degenerate, recalc_normals_outside, fill_holes, triangulate_ngons) and save the repaired .blend."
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
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "scene": { "type": "string", "description": "Scene name (default: 'default')" },
                "target": { "type": "string", "description": "'all' or exact mesh object name (default: 'all')" },
                "operations": {
                    "type": "array",
                    "items": {
                        "type": "string",
                        "enum": [
                            "apply_scale",
                            "merge_doubles",
                            "delete_loose",
                            "dissolve_degenerate",
                            "recalc_normals_outside",
                            "fill_holes",
                            "triangulate_ngons"
                        ]
                    },
                    "description": "Ordered repair operations to apply"
                },
                "merge_distance": { "type": "number", "description": "Weld threshold in meters for merge_doubles (default: 0.00001)" }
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
        let bin = require_blender()?;
        let scene = sanitize_scene_name(args.get("scene").and_then(|v| v.as_str()));
        let target = args.get("target").and_then(|v| v.as_str()).unwrap_or("all");
        let merge_distance = args
            .get("merge_distance")
            .and_then(|v| v.as_f64())
            .unwrap_or(1e-5);
        let ops: Vec<String> = args
            .get("operations")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .filter(|v: &Vec<String>| !v.is_empty())
            .unwrap_or_else(|| {
                vec![
                    "apply_scale".into(),
                    "merge_doubles".into(),
                    "delete_loose".into(),
                    "dissolve_degenerate".into(),
                    "recalc_normals_outside".into(),
                ]
            });

        let blend_path = scene_blend_path(ctx, &scene);
        if !blend_path.is_file() {
            return Ok(ToolOutput::err(format!(
                "Scene '{scene}' does not exist yet. Run `blender_execute` first."
            )));
        }
        let _ = backup_scene_if_exists(ctx, &scene)?;

        let res = run_blender_python(
            &bin,
            Some(blend_path.as_path()),
            PY_REPAIR_SCRIPT,
            &json!({
                "target": target,
                "operations": ops,
                "merge_distance": merge_distance,
                "save_path": blend_path,
            }),
            120,
            cancel,
        )
        .await?;

        if let Some(payload) = res.payload {
            Ok(ToolOutput::ok(serde_json::to_string_pretty(&payload)?))
        } else {
            Ok(ToolOutput::err(format!(
                "Geometry repair failed (exit {}):\n{}",
                res.exit_code,
                tail_lines(&format!("{}\n{}", res.stdout, res.stderr), 25)
            )))
        }
    }
}

pub struct BlenderRenderTool;
#[async_trait]
impl AgentTool for BlenderRenderTool {
    fn name(&self) -> &str {
        "blender_render"
    }
    fn description(&self) -> &str {
        "Render a Blender scene to a PNG still or H.264 MP4 animation (Cycles CPU/GPU, EEVEE, or Workbench) with automatic camera/lighting fallback and inline preview artifact."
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
                "scene": { "type": "string", "description": "Scene name (default: 'default')" },
                "engine": {
                    "type": "string",
                    "enum": ["CYCLES_CPU", "CYCLES_GPU", "EEVEE", "WORKBENCH"],
                    "description": "Render engine (default: 'CYCLES_CPU' to avoid VRAM contention with local LLMs; use 'WORKBENCH' for instant previews or 'CYCLES_GPU' when GPU VRAM is free)"
                },
                "mode": { "type": "string", "enum": ["still", "anim"], "description": "Render still PNG or H.264 MP4 animation (default: 'still')" },
                "samples": { "type": "integer", "description": "Render samples (default: 32, max: 512)" },
                "width": { "type": "integer", "description": "Image width in pixels (default: 768)" },
                "height": { "type": "integer", "description": "Image height in pixels (default: 512)" },
                "camera_mode": { "type": "string", "enum": ["scene", "orbit"], "description": "Use scene camera (auto-created if missing) or orbit camera around bounds (default: 'scene')" },
                "azimuth": { "type": "number", "description": "Orbit azimuth degrees (default: 315)" },
                "elevation": { "type": "number", "description": "Orbit elevation degrees (default: 28)" },
                "zoom": { "type": "number", "description": "Orbit zoom factor (default: 1.0)" },
                "focal": { "type": "number", "description": "Orbit camera lens mm (default: 50)" },
                "fps": { "type": "integer", "description": "Animation FPS (mode='anim')" },
                "frame_start": { "type": "integer", "description": "Animation start frame (mode='anim')" },
                "frame_end": { "type": "integer", "description": "Animation end frame (mode='anim', max 300 frames)" },
                "filename": { "type": "string", "description": "Optional output filename inside artifacts dir" }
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
        let bin = require_blender()?;
        let scene = sanitize_scene_name(args.get("scene").and_then(|v| v.as_str()));
        let mode = args
            .get("mode")
            .and_then(|v| v.as_str())
            .unwrap_or("still")
            .to_ascii_lowercase();
        let ext = if mode == "anim" { "mp4" } else { "png" };
        let default_name = format!(
            "blender_{}_{}.{}",
            scene,
            Local::now().format("%H%M%S"),
            ext
        );
        let safe_fname = args
            .get("filename")
            .and_then(|v| v.as_str())
            .and_then(|s| Path::new(s).file_name())
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or(default_name);
        let safe_fname = if safe_fname
            .to_ascii_lowercase()
            .ends_with(&format!(".{ext}"))
        {
            safe_fname
        } else {
            format!("{safe_fname}.{ext}")
        };

        std::fs::create_dir_all(&ctx.artifacts_dir)?;
        let out_path = ctx.artifacts_dir.join(&safe_fname);
        let blend_path = scene_blend_path(ctx, &scene);
        let open_blend = if blend_path.is_file() {
            Some(blend_path.as_path())
        } else {
            None
        };

        let mut payload = args.clone();
        if let Some(map) = payload.as_object_mut() {
            map.insert("out_path".into(), json!(out_path));
        }

        let timeout_secs = args
            .get("timeout_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(DEFAULT_RENDER_TIMEOUT_SECS);

        let res = run_blender_python(
            &bin,
            open_blend,
            PY_RENDER_SCRIPT,
            &payload,
            timeout_secs,
            cancel,
        )
        .await?;

        if let Some(p) = res.payload {
            let ok = p.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            if ok && out_path.is_file() {
                let msg = format!(
                    "Rendered Blender scene `{scene}` ({mode}, engine={}, {}x{}, {} samples) -> {}",
                    p.get("engine_used").and_then(|v| v.as_str()).unwrap_or("?"),
                    p.get("resolution")
                        .and_then(|v| v.get(0))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0),
                    p.get("resolution")
                        .and_then(|v| v.get(1))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0),
                    p.get("samples").and_then(|v| v.as_u64()).unwrap_or(0),
                    out_path.display()
                );
                let mut out = ToolOutput::ok(msg);
                out.artifact_path = Some(out_path.to_string_lossy().to_string());
                return Ok(out);
            }
            return Ok(ToolOutput::err(serde_json::to_string_pretty(&p)?));
        }

        Ok(ToolOutput::err(format!(
            "Blender render failed (exit {}):\n{}",
            res.exit_code,
            tail_lines(&format!("{}\n{}", res.stdout, res.stderr), 30)
        )))
    }
}

pub struct BlenderExportTool;
#[async_trait]
impl AgentTool for BlenderExportTool {
    fn name(&self) -> &str {
        "blender_export"
    }
    fn description(&self) -> &str {
        "Export a Blender scene (or single object) to `.glb`, `.stl`, `.ply`, `.obj`, or `.blend` into workspace and artifacts for download/3D printing."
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
    fn cancellable(&self) -> bool {
        true
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "scene": { "type": "string", "description": "Scene name (default: 'default')" },
                "format": {
                    "type": "string",
                    "enum": ["glb", "stl", "ply", "obj", "blend"],
                    "description": "Export file format"
                },
                "output_path": { "type": "string", "description": "Optional workspace-relative path to also save the exported file" },
                "target": { "type": "string", "description": "Optional exact object name to export (default: all objects)" }
            },
            "required": ["format"]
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
        let bin = require_blender()?;
        let scene = sanitize_scene_name(args.get("scene").and_then(|v| v.as_str()));
        let fmt = args
            .get("format")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("missing 'format'"))?
            .trim()
            .to_ascii_lowercase();
        if !matches!(fmt.as_str(), "glb" | "stl" | "ply" | "obj" | "blend") {
            return Ok(ToolOutput::err(format!(
                "Unsupported export format '{fmt}'. Use glb, stl, ply, obj, or blend."
            )));
        }

        let blend_path = scene_blend_path(ctx, &scene);
        if !blend_path.is_file() {
            return Ok(ToolOutput::err(format!(
                "Scene '{scene}' does not exist yet. Run `blender_execute` first."
            )));
        }

        std::fs::create_dir_all(&ctx.artifacts_dir)?;
        let art_name = format!(
            "blender_{}_{}.{}",
            scene,
            Local::now().format("%H%M%S"),
            fmt
        );
        let art_path = ctx.artifacts_dir.join(&art_name);

        let ws_out = match args
            .get("output_path")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            Some(raw) => Some(ctx.resolve_path(raw, true)?),
            None => None,
        };

        let target = args.get("target").and_then(|v| v.as_str());
        let res = run_blender_python(
            &bin,
            Some(blend_path.as_path()),
            PY_EXPORT_SCRIPT,
            &json!({
                "format": fmt,
                "out_path": art_path,
                "target": target,
            }),
            180,
            cancel,
        )
        .await?;

        if let Some(p) = res.payload {
            let ok = p.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            if ok && art_path.is_file() {
                if let Some(ws_path) = &ws_out {
                    if let Some(parent) = ws_path.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::copy(&art_path, ws_path)?;
                }
                let size_bytes = p.get("size_bytes").and_then(|v| v.as_u64()).unwrap_or(0);
                let mut msg = format!(
                    "Exported Blender scene `{scene}` as .{fmt} ({size_bytes} bytes)\nArtifact: {}",
                    art_path.display()
                );
                if let Some(ws_path) = ws_out {
                    msg.push_str(&format!("\nWorkspace file: {}", ws_path.display()));
                }
                let mut out = ToolOutput::ok(msg);
                out.artifact_path = Some(art_path.to_string_lossy().to_string());
                return Ok(out);
            }
            return Ok(ToolOutput::err(serde_json::to_string_pretty(&p)?));
        }

        Ok(ToolOutput::err(format!(
            "Blender export failed (exit {}):\n{}",
            res.exit_code,
            tail_lines(&format!("{}\n{}", res.stdout, res.stderr), 25)
        )))
    }
}

pub struct BlenderSceneResetTool;
#[async_trait]
impl AgentTool for BlenderSceneResetTool {
    fn name(&self) -> &str {
        "blender_scene_reset"
    }
    fn description(&self) -> &str {
        "Undo the last Blender scene modification (restore previous .blend backup) or reset/delete a saved workspace scene."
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
                "scene": { "type": "string", "description": "Scene name (default: 'default')" },
                "action": {
                    "type": "string",
                    "enum": ["undo", "reset"],
                    "description": "'undo' restores previous .blend snapshot; 'reset' clears the scene for a fresh start (default: 'undo')"
                }
            }
        })
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let scene = sanitize_scene_name(args.get("scene").and_then(|v| v.as_str()));
        let action = args
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("undo")
            .to_ascii_lowercase();
        let cur = scene_blend_path(ctx, &scene);
        let prev = scene_prev_path(ctx, &scene);

        match action.as_str() {
            "undo" => {
                if !prev.is_file() {
                    return Ok(ToolOutput::err(format!(
                        "No previous backup exists for Blender scene '{scene}'."
                    )));
                }
                std::fs::copy(&prev, &cur)?;
                Ok(ToolOutput::ok(format!(
                    "Restored Blender scene '{scene}' from previous backup ({})",
                    cur.display()
                )))
            }
            "reset" => {
                let existed = cur.is_file();
                if existed {
                    let _ = std::fs::copy(&cur, &prev);
                    std::fs::remove_file(&cur)?;
                }
                Ok(ToolOutput::ok(format!(
                    "Reset Blender scene '{scene}' (previous version backed up: {existed}). Next `blender_execute` starts fresh."
                )))
            }
            other => Ok(ToolOutput::err(format!(
                "Invalid action '{other}'. Use 'undo' or 'reset'."
            ))),
        }
    }
}
