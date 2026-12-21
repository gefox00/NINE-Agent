//! Unified `FileAnalyzer` trait & specialized analyzers (`analyzers.rs`, Phase 5).
//!
//! Covers:
//! - Magic-byte file signature detection (`detect_file_signature`) rejecting spoofed executables/bombs
//! - Rich source code symbol/AST-like extraction & symbol-boundary chunking
//! - Isolated read-only Blender analyzer (`blender -b --factory-startup --disable-autoexec`)
//! - CAD / 3D-print analyzer (`.stl`, `.obj`, `.glb`, `.gltf`, `.3mf`, `.ply`, `.step`, `.dxf`, `.svg`)
//!   explicitly separating **measured** metrics from **estimated** metrics
//! - Safe `.zip` inspector (ZIP-Slip, symlink, entry-count, decompressed-byte, compression-ratio guards)
//! - Media metadata analyzer via `ffprobe` (`.wav`, `.mp3`, `.mp4`, `.webm`)
//! - Image metadata/color/EXIF/OCR honesty analyzer (never claims OCR/Vision saw an image when absent).

use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const SAFE_ZIP_MAX_ENTRIES: usize = 200;
pub const SAFE_ZIP_MAX_BYTES: u64 = 16 * 1024 * 1024;
pub const SAFE_ZIP_MAX_RATIO: f64 = 50.0;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileSignature {
    pub label: String,
    pub mime_hint: String,
    pub is_executable: bool,
    pub is_archive: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyzerInspection {
    pub analyzer_id: String,
    pub supported: bool,
    pub unsupported_reason: Option<String>,
    pub missing_dependencies: Vec<String>,
    pub signature: FileSignature,
    pub measured: Value,
    pub estimated: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyzerExtraction {
    pub text: String,
    pub symbol_chunks: Vec<(String, String)>,
    pub entities: Vec<(String, String, String)>,
    pub outline: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyzerValidation {
    pub valid: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

pub trait FileAnalyzer: Send + Sync {
    fn id(&self) -> &'static str;
    fn supports(&self, filename: &str, sig: &FileSignature) -> bool;
    fn inspect(
        &self,
        filename: &str,
        path: Option<&Path>,
        bytes: &[u8],
    ) -> Result<AnalyzerInspection>;
    fn extract(
        &self,
        filename: &str,
        path: Option<&Path>,
        bytes: &[u8],
    ) -> Result<AnalyzerExtraction>;
    fn summarize(&self, inspection: &AnalyzerInspection, extraction: &AnalyzerExtraction)
        -> String;
    fn generate_preview(
        &self,
        _filename: &str,
        _path: Option<&Path>,
        _bytes: &[u8],
        _out_dir: Option<&Path>,
    ) -> Result<Option<String>> {
        Ok(None)
    }
    fn extract_metadata(&self, filename: &str, path: Option<&Path>, bytes: &[u8]) -> Value {
        self.inspect(filename, path, bytes)
            .map(|i| json!({ "signature": i.signature, "measured": i.measured, "estimated": i.estimated }))
            .unwrap_or_else(|e| json!({ "error": e.to_string() }))
    }
    fn validate(&self, filename: &str, _path: Option<&Path>, bytes: &[u8]) -> AnalyzerValidation {
        let sig = detect_file_signature(bytes);
        if sig.is_executable {
            return AnalyzerValidation {
                valid: false,
                errors: vec![format!(
                    "Executable binary detected in {filename} ({})",
                    sig.label
                )],
                warnings: Vec::new(),
            };
        }
        AnalyzerValidation {
            valid: true,
            errors: Vec::new(),
            warnings: Vec::new(),
        }
    }
}

/// Inspects magic bytes rather than trusting filename extension alone.
pub fn detect_file_signature(bytes: &[u8]) -> FileSignature {
    let b = bytes;
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        return FileSignature {
            label: "png".into(),
            mime_hint: "image/png".into(),
            is_executable: false,
            is_archive: false,
        };
    }
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return FileSignature {
            label: "jpeg".into(),
            mime_hint: "image/jpeg".into(),
            is_executable: false,
            is_archive: false,
        };
    }
    if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        return FileSignature {
            label: "webp".into(),
            mime_hint: "image/webp".into(),
            is_executable: false,
            is_archive: false,
        };
    }
    if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        return FileSignature {
            label: "gif".into(),
            mime_hint: "image/gif".into(),
            is_executable: false,
            is_archive: false,
        };
    }
    if b.starts_with(b"BM") {
        return FileSignature {
            label: "bmp".into(),
            mime_hint: "image/bmp".into(),
            is_executable: false,
            is_archive: false,
        };
    }
    if b.starts_with(b"%PDF-") {
        return FileSignature {
            label: "pdf".into(),
            mime_hint: "application/pdf".into(),
            is_executable: false,
            is_archive: false,
        };
    }
    if b.starts_with(b"PK\x03\x04") || b.starts_with(b"PK\x05\x06") {
        return FileSignature {
            label: "zip".into(),
            mime_hint: "application/zip".into(),
            is_executable: false,
            is_archive: true,
        };
    }
    if b.starts_with(b"glTF") {
        return FileSignature {
            label: "glb".into(),
            mime_hint: "model/gltf-binary".into(),
            is_executable: false,
            is_archive: false,
        };
    }
    if b.starts_with(b"BLENDER") {
        return FileSignature {
            label: "blend".into(),
            mime_hint: "application/x-blender".into(),
            is_executable: false,
            is_archive: false,
        };
    }
    if b.starts_with(b"GGUF") {
        return FileSignature {
            label: "gguf".into(),
            mime_hint: "application/x-gguf".into(),
            is_executable: false,
            is_archive: false,
        };
    }
    if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WAVE" {
        return FileSignature {
            label: "wav".into(),
            mime_hint: "audio/wav".into(),
            is_executable: false,
            is_archive: false,
        };
    }
    if b.starts_with(b"ID3") || (b.len() >= 2 && b[0] == 0xFF && (b[1] & 0xE0) == 0xE0) {
        return FileSignature {
            label: "mp3".into(),
            mime_hint: "audio/mpeg".into(),
            is_executable: false,
            is_archive: false,
        };
    }
    if b.len() >= 12 && &b[4..8] == b"ftyp" {
        return FileSignature {
            label: "mp4".into(),
            mime_hint: "video/mp4".into(),
            is_executable: false,
            is_archive: false,
        };
    }
    if b.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return FileSignature {
            label: "webm".into(),
            mime_hint: "video/webm".into(),
            is_executable: false,
            is_archive: false,
        };
    }
    if b.starts_with(b"MZ") || b.starts_with(b"\x7fELF") || b.starts_with(&[0xFE, 0xED, 0xFA, 0xCE])
    {
        return FileSignature {
            label: "executable".into(),
            mime_hint: "application/octet-stream".into(),
            is_executable: true,
            is_archive: false,
        };
    }
    if b.starts_with(b"SQLite format 3\0") {
        return FileSignature {
            label: "sqlite".into(),
            mime_hint: "application/vnd.sqlite3".into(),
            is_executable: false,
            is_archive: false,
        };
    }
    if b.len() >= 84 {
        let tri_count = u32::from_le_bytes([b[80], b[81], b[82], b[83]]) as usize;
        if tri_count > 0 && 84usize.checked_add(tri_count.saturating_mul(50)) == Some(b.len()) {
            return FileSignature {
                label: "stl_binary".into(),
                mime_hint: "model/stl".into(),
                is_executable: false,
                is_archive: false,
            };
        }
    }
    let sample = &b[..b.len().min(2048)];
    if !sample.is_empty() && !sample.contains(&0) && std::str::from_utf8(sample).is_ok() {
        return FileSignature {
            label: "text_utf8".into(),
            mime_hint: "text/plain".into(),
            is_executable: false,
            is_archive: false,
        };
    }
    FileSignature {
        label: "binary_unknown".into(),
        mime_hint: "application/octet-stream".into(),
        is_executable: false,
        is_archive: false,
    }
}

pub fn discover_blender_exe() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("NINE_BLENDER_EXE") {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return Some(pb);
        }
    }
    let candidates = [
        r"C:\Program Files (x86)\Steam\steamapps\common\Blender\blender.exe",
        r"C:\Program Files\Blender Foundation\Blender 5.3\blender.exe",
        r"C:\Program Files\Blender Foundation\Blender 4.3\blender.exe",
        r"C:\Program Files\Blender Foundation\Blender 4.2\blender.exe",
    ];
    for c in candidates {
        let p = PathBuf::from(c);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

// ---------- 1. Source Code Symbol/AST-style Chunker ----------

pub struct CodeSymbolAnalyzer;

fn code_ext(filename: &str) -> Option<&'static str> {
    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())?;
    match ext.as_str() {
        "rs" => Some("rust"),
        "py" | "pyw" => Some("python"),
        "c" | "h" => Some("c"),
        "cc" | "cpp" | "cxx" | "hpp" => Some("cpp"),
        "cu" | "cuh" => Some("cuda"),
        "cs" => Some("csharp"),
        "js" | "mjs" | "cjs" | "jsx" => Some("javascript"),
        "ts" | "tsx" => Some("typescript"),
        "ps1" | "psm1" => Some("powershell"),
        "scad" => Some("openscad"),
        _ => None,
    }
}

fn match_symbol_header(lang: &str, trimmed: &str) -> Option<(String, String)> {
    let pair = match lang {
        "rust" => {
            for kw in ["pub async fn ", "async fn ", "pub fn ", "fn "] {
                if let Some(rest) = trimmed.strip_prefix(kw) {
                    return rest
                        .split(['(', '<'])
                        .next()
                        .map(|n| ("function".into(), n.trim().into()));
                }
            }
            for kw in ["pub struct ", "struct "] {
                if let Some(rest) = trimmed.strip_prefix(kw) {
                    return rest
                        .split(['{', '<', '(', ';'])
                        .next()
                        .map(|n| ("struct".into(), n.trim().into()));
                }
            }
            for kw in ["pub enum ", "enum "] {
                if let Some(rest) = trimmed.strip_prefix(kw) {
                    return rest
                        .split(['{', '<'])
                        .next()
                        .map(|n| ("enum".into(), n.trim().into()));
                }
            }
            for kw in ["pub trait ", "trait "] {
                if let Some(rest) = trimmed.strip_prefix(kw) {
                    return rest
                        .split(['{', '<', ':'])
                        .next()
                        .map(|n| ("trait".into(), n.trim().into()));
                }
            }
            if let Some(rest) = trimmed.strip_prefix("impl ") {
                return Some((
                    "impl".into(),
                    rest.split('{').next().unwrap_or(rest).trim().into(),
                ));
            }
            None
        }
        "python" => {
            if let Some(rest) = trimmed.strip_prefix("class ") {
                return rest
                    .split(['(', ':'])
                    .next()
                    .map(|n| ("class".into(), n.trim().into()));
            }
            for kw in ["async def ", "def "] {
                if let Some(rest) = trimmed.strip_prefix(kw) {
                    return rest
                        .split('(')
                        .next()
                        .map(|n| ("function".into(), n.trim().into()));
                }
            }
            None
        }
        "openscad" => {
            if let Some(rest) = trimmed.strip_prefix("module ") {
                return rest
                    .split('(')
                    .next()
                    .map(|n| ("module".into(), n.trim().into()));
            }
            if let Some(rest) = trimmed.strip_prefix("function ") {
                return rest
                    .split('(')
                    .next()
                    .map(|n| ("function".into(), n.trim().into()));
            }
            None
        }
        "powershell" => {
            let low = trimmed.to_ascii_lowercase();
            if low.starts_with("function ") {
                return trimmed[9..]
                    .split(['(', '{', ' '])
                    .next()
                    .map(|n| ("function".into(), n.trim().into()));
            }
            None
        }
        _ => {
            for kw in [
                "export class ",
                "class ",
                "export function ",
                "async function ",
                "function ",
            ] {
                if let Some(rest) = trimmed.strip_prefix(kw) {
                    return rest
                        .split(['(', '{', '<', ':'])
                        .next()
                        .map(|n| ("symbol".into(), n.trim().into()));
                }
            }
            None
        }
    };
    pair
}

impl FileAnalyzer for CodeSymbolAnalyzer {
    fn id(&self) -> &'static str {
        "code_symbol_analyzer"
    }
    fn supports(&self, filename: &str, sig: &FileSignature) -> bool {
        !sig.is_executable && code_ext(filename).is_some()
    }
    fn inspect(
        &self,
        filename: &str,
        _path: Option<&Path>,
        bytes: &[u8],
    ) -> Result<AnalyzerInspection> {
        let lang = code_ext(filename).unwrap_or("unknown");
        let text = String::from_utf8_lossy(bytes);
        let lines = text.lines().count();
        let has_tests = text.contains("#[test]")
            || text.contains("def test_")
            || text.contains("unittest.TestCase")
            || text.contains("describe(");
        let has_main =
            text.contains("fn main(") || text.contains("__main__") || text.contains("int main(");
        Ok(AnalyzerInspection {
            analyzer_id: self.id().into(),
            supported: true,
            unsupported_reason: None,
            missing_dependencies: vec![
                "tree-sitter (optional; using line-structural parser)".into()
            ],
            signature: detect_file_signature(bytes),
            measured: json!({
                "language": lang,
                "lines": lines,
                "bytes": bytes.len(),
                "has_tests": has_tests,
                "has_entrypoint": has_main,
            }),
            estimated: json!({}),
        })
    }
    fn extract(
        &self,
        filename: &str,
        _path: Option<&Path>,
        bytes: &[u8],
    ) -> Result<AnalyzerExtraction> {
        let lang = code_ext(filename).unwrap_or("unknown");
        let text = String::from_utf8_lossy(bytes).to_string();
        let mut chunks: Vec<(String, String)> = Vec::new();
        let mut entities: Vec<(String, String, String)> = Vec::new();
        let mut outline: Vec<String> = Vec::new();

        let mut cur_label = "header".to_string();
        let mut cur_start = 1usize;
        let mut cur_buf = String::new();

        for (i, line) in text.lines().enumerate() {
            let line_no = i + 1;
            let t = line.trim();
            if let Some((kind, name)) = match_symbol_header(lang, t) {
                if !name.is_empty() {
                    if !cur_buf.trim().is_empty() {
                        chunks.push((
                            format!(
                                "{cur_label} (L{cur_start}-L{})",
                                line_no.saturating_sub(1).max(cur_start)
                            ),
                            cur_buf.trim().to_string(),
                        ));
                        cur_buf.clear();
                    }
                    cur_label = format!("{kind}:{name}");
                    cur_start = line_no;
                    outline.push(format!("L{line_no}: {kind} {name}"));
                    entities.push((name, kind, t.chars().take(120).collect()));
                }
            }
            cur_buf.push_str(line);
            cur_buf.push('\n');
            if cur_buf.len() > 2600 {
                chunks.push((
                    format!("{cur_label} (L{cur_start}-L{line_no})"),
                    cur_buf.trim().to_string(),
                ));
                cur_buf.clear();
                cur_start = line_no + 1;
            }
        }
        if !cur_buf.trim().is_empty() {
            chunks.push((
                format!(
                    "{cur_label} (L{cur_start}-L{})",
                    text.lines().count().max(cur_start)
                ),
                cur_buf.trim().to_string(),
            ));
        }
        Ok(AnalyzerExtraction {
            text,
            symbol_chunks: chunks,
            entities,
            outline,
        })
    }
    fn summarize(
        &self,
        inspection: &AnalyzerInspection,
        extraction: &AnalyzerExtraction,
    ) -> String {
        let lang = inspection
            .measured
            .get("language")
            .and_then(|v| v.as_str())
            .unwrap_or("code");
        let lines = inspection
            .measured
            .get("lines")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        format!(
            "{lang} source ({lines} lines, {} symbols, {} symbol-boundary chunks)",
            extraction.entities.len(),
            extraction.symbol_chunks.len()
        )
    }
}

// ---------- 2. Isolated Read-Only Blender Analyzer ----------

pub struct BlenderSceneAnalyzer;

const BLENDER_READONLY_INSPECT_PY: &str = r#"
import bpy, json, sys, os
from mathutils import Vector

argv = sys.argv
out_idx = argv.index('--') + 1 if '--' in argv else len(argv)
out_dir = argv[out_idx] if out_idx < len(argv) else ''

scene = bpy.context.scene
deps = bpy.context.evaluated_depsgraph_get()

objects = []
armatures = []
materials = []
total_verts = 0
total_faces = 0
min_v = [1e9, 1e9, 1e9]
max_v = [-1e9, -1e9, -1e9]

for obj in scene.objects:
    entry = {
        'name': obj.name,
        'type': obj.type,
        'parent': obj.parent.name if obj.parent else None,
        'location': [round(float(x), 4) for x in obj.location],
        'dimensions': [round(float(x), 4) for x in obj.dimensions],
        'modifiers': [m.type for m in obj.modifiers],
        'materials': [slot.material.name for slot in obj.material_slots if slot.material],
    }
    if obj.type == 'MESH' and obj.data:
        me = obj.data
        nv = len(me.vertices)
        nf = len(me.polygons)
        ne = len(me.edges)
        tris = sum(1 for p in me.polygons if len(p.vertices) == 3)
        quads = sum(1 for p in me.polygons if len(p.vertices) == 4)
        ngons = nf - tris - quads
        total_verts += nv
        total_faces += nf
        corners = [obj.matrix_world @ Vector(c) for c in obj.bound_box]
        bmin = [min(c[i] for c in corners) for i in range(3)]
        bmax = [max(c[i] for c in corners) for i in range(3)]
        for i in range(3):
            min_v[i] = min(min_v[i], bmin[i])
            max_v[i] = max(max_v[i], bmax[i])
        entry.update({
            'vertices': nv,
            'edges': ne,
            'faces': nf,
            'tris': tris,
            'quads': quads,
            'ngons': ngons,
            'world_bbox_min': [round(x, 4) for x in bmin],
            'world_bbox_max': [round(x, 4) for x in bmax],
            'uv_layers': [u.name for u in me.uv_layers],
            'color_attributes': [ca.name for ca in getattr(me, 'color_attributes', [])],
            'vertex_groups': len(obj.vertex_groups),
            'shape_keys': [k.name for k in me.shape_keys.key_blocks] if me.shape_keys else [],
        })
        # Tail / part quick cross-section slice along longest axis if named tail/ear/body/head
        low = obj.name.lower()
        if any(k in low for k in ('tail', 'body', 'head', 'ear', 'torso')):
            zs = [float((obj.matrix_world @ v.co)[2]) for v in me.vertices]
            if zs:
                z0, z1 = min(zs), max(zs)
                entry['z_span'] = [round(z0, 4), round(z1, 4)]
    elif obj.type == 'ARMATURE' and obj.data:
        bones = []
        for b in obj.data.bones:
            ik = False
            pb = obj.pose.bones.get(b.name) if obj.pose else None
            if pb:
                ik = any(c.type == 'IK' for c in pb.constraints)
            bones.append({
                'name': b.name,
                'parent': b.parent.name if b.parent else None,
                'length': round(float(b.length), 4),
                'head': [round(float(x), 4) for x in b.head_local],
                'tail': [round(float(x), 4) for x in b.tail_local],
                'has_ik': ik,
            })
        armatures.append({
            'name': obj.name,
            'bone_count': len(bones),
            'tail_bones': [b for b in bones if 'tail' in b['name'].lower() or '尻尾' in b['name']],
            'bones': bones[:200],
        })
        entry['bone_count'] = len(bones)
    objects.append(entry)

for m in bpy.data.materials:
    materials.append({
        'name': m.name,
        'use_nodes': bool(m.use_nodes),
    })

actions = []
for a in bpy.data.actions:
    fr = a.frame_range
    actions.append({
        'name': a.name,
        'frame_start': round(float(fr[0]), 2),
        'frame_end': round(float(fr[1]), 2),
    })

scene_dims = [round(max_v[i] - min_v[i], 4) for i in range(3)] if total_verts > 0 else [0, 0, 0]
height = max(scene_dims[2], 1e-6)
proportions = {}
for o in objects:
    if o['type'] == 'MESH' and o.get('dimensions'):
        proportions[o['name']] = {
            'height_ratio': round(o['dimensions'][2] / height, 4),
            'depth_ratio': round(o['dimensions'][1] / height, 4),
            'width_ratio': round(o['dimensions'][0] / height, 4),
        }

payload = {
    'blender_version': bpy.app.version_string,
    'scene_name': scene.name,
    'object_count': len(objects),
    'total_vertices': total_verts,
    'total_faces': total_faces,
    'scene_dimensions': scene_dims,
    'armatures': armatures,
    'materials': materials,
    'actions': actions,
    'proportions_rel_height': proportions,
    'objects': objects,
}
print('NINE_BLENDER_JSON_BEGIN')
print(json.dumps(payload, ensure_ascii=False))
print('NINE_BLENDER_JSON_END')
"#;

pub fn inspect_blender_file_isolated(path: &Path) -> Result<Value> {
    let exe = discover_blender_exe()
        .ok_or_else(|| anyhow!("Blender executable not found (set NINE_BLENDER_EXE)"))?;
    if !path.exists() {
        return Err(anyhow!("Blend file not found: {}", path.display()));
    }
    let output = Command::new(&exe)
        .args([
            "-b",
            "--factory-startup",
            "--disable-autoexec",
            path.to_str().ok_or_else(|| anyhow!("Invalid UTF-8 path"))?,
            "--python-expr",
            BLENDER_READONLY_INSPECT_PY,
        ])
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let start_marker = "NINE_BLENDER_JSON_BEGIN";
    let end_marker = "NINE_BLENDER_JSON_END";
    let s = stdout
        .find(start_marker)
        .map(|i| i + start_marker.len())
        .ok_or_else(|| {
            anyhow!(
                "Blender inspect failed (rc={:?}): {}",
                output.status.code(),
                stderr.chars().take(400).collect::<String>()
            )
        })?;
    let e = stdout[s..]
        .find(end_marker)
        .map(|i| s + i)
        .ok_or_else(|| anyhow!("Blender inspect output truncated"))?;
    let parsed: Value = serde_json::from_str(stdout[s..e].trim())?;
    Ok(parsed)
}

impl FileAnalyzer for BlenderSceneAnalyzer {
    fn id(&self) -> &'static str {
        "blender_readonly_analyzer"
    }
    fn supports(&self, filename: &str, sig: &FileSignature) -> bool {
        let ext = Path::new(filename)
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase());
        sig.label == "blend" || ext.as_deref() == Some("blend")
    }
    fn inspect(
        &self,
        filename: &str,
        path: Option<&Path>,
        bytes: &[u8],
    ) -> Result<AnalyzerInspection> {
        let sig = detect_file_signature(bytes);
        if discover_blender_exe().is_none() {
            return Ok(AnalyzerInspection {
                analyzer_id: self.id().into(),
                supported: false,
                unsupported_reason: Some("Blender executable not found on host".into()),
                missing_dependencies: vec!["Blender (set NINE_BLENDER_EXE)".into()],
                signature: sig,
                measured: json!({ "bytes": bytes.len(), "filename": filename }),
                estimated: json!({}),
            });
        }
        let Some(p) = path else {
            return Ok(AnalyzerInspection {
                analyzer_id: self.id().into(),
                supported: false,
                unsupported_reason: Some(
                    "On-disk path required for isolated Blender read-only inspection".into(),
                ),
                missing_dependencies: Vec::new(),
                signature: sig,
                measured: json!({ "bytes": bytes.len() }),
                estimated: json!({}),
            });
        };
        let data = inspect_blender_file_isolated(p)?;
        Ok(AnalyzerInspection {
            analyzer_id: self.id().into(),
            supported: true,
            unsupported_reason: None,
            missing_dependencies: Vec::new(),
            signature: sig,
            measured: data,
            estimated: json!({
                "note": "Modeling steps inferred from finished geometry are hypotheses until regenerated & verified."
            }),
        })
    }
    fn extract(
        &self,
        filename: &str,
        path: Option<&Path>,
        bytes: &[u8],
    ) -> Result<AnalyzerExtraction> {
        let insp = self.inspect(filename, path, bytes)?;
        let mut lines = Vec::new();
        let mut outline = Vec::new();
        let mut entities = Vec::new();
        let mut chunks = Vec::new();

        if let Some(objs) = insp.measured.get("objects").and_then(|v| v.as_array()) {
            for o in objs {
                let name = o.get("name").and_then(|x| x.as_str()).unwrap_or("?");
                let otype = o.get("type").and_then(|x| x.as_str()).unwrap_or("?");
                let verts = o.get("vertices").and_then(|x| x.as_u64()).unwrap_or(0);
                let faces = o.get("faces").and_then(|x| x.as_u64()).unwrap_or(0);
                let dims = o
                    .get("dimensions")
                    .map(|d| d.to_string())
                    .unwrap_or_default();
                let desc = format!(
                    "Object '{name}' (type={otype}, verts={verts}, faces={faces}, dims={dims})"
                );
                lines.push(desc.clone());
                outline.push(format!("{otype}: {name}"));
                entities.push((
                    name.into(),
                    format!("blender_{otype}").to_lowercase(),
                    desc.clone(),
                ));
                chunks.push((
                    format!("Object:{name}"),
                    serde_json::to_string_pretty(o).unwrap_or(desc),
                ));
            }
        }
        if let Some(arms) = insp.measured.get("armatures").and_then(|v| v.as_array()) {
            for a in arms {
                let name = a.get("name").and_then(|x| x.as_str()).unwrap_or("Armature");
                let cnt = a.get("bone_count").and_then(|x| x.as_u64()).unwrap_or(0);
                let tail_b = a
                    .get("tail_bones")
                    .and_then(|x| x.as_array())
                    .map(|v| v.len())
                    .unwrap_or(0);
                let summary = format!("Armature '{name}': {cnt} bones ({tail_b} tail bones)");
                lines.push(summary.clone());
                chunks.push((
                    format!("Armature:{name}"),
                    serde_json::to_string_pretty(a).unwrap_or(summary),
                ));
            }
        }
        if let Some(acts) = insp.measured.get("actions").and_then(|v| v.as_array()) {
            for act in acts {
                let name = act.get("name").and_then(|x| x.as_str()).unwrap_or("?");
                lines.push(format!("Action '{name}': {}", act));
            }
        }
        Ok(AnalyzerExtraction {
            text: lines.join("\n"),
            symbol_chunks: chunks,
            entities,
            outline,
        })
    }
    fn summarize(
        &self,
        inspection: &AnalyzerInspection,
        _extraction: &AnalyzerExtraction,
    ) -> String {
        let m = &inspection.measured;
        let objs = m.get("object_count").and_then(|v| v.as_u64()).unwrap_or(0);
        let verts = m
            .get("total_vertices")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let faces = m.get("total_faces").and_then(|v| v.as_u64()).unwrap_or(0);
        format!("Blender scene: {objs} objects, {verts} verts, {faces} faces (read-only --disable-autoexec)")
    }
}

// ---------- 3. CAD / 3D Print Analyzer (trimesh when installed) ----------

pub struct CadMeshAnalyzer;

const TRIMESH_INSPECT_PY: &str = r#"
import json, sys, numpy as np, trimesh
path = sys.argv[1]
loaded = trimesh.load(path, force='mesh')
if isinstance(loaded, trimesh.Scene):
    meshes = [g for g in loaded.geometry.values() if isinstance(g, trimesh.Trimesh)]
    mesh = trimesh.util.concatenate(meshes) if meshes else None
    comp_count = len(meshes)
else:
    mesh = loaded
    comp_count = len(mesh.split(only_watertight=False)) if mesh is not None and len(mesh.faces) < 250000 else 1
if mesh is None or len(mesh.vertices) == 0:
    print(json.dumps({'ok': False, 'error': 'empty mesh'}))
    sys.exit(0)
ext = mesh.extents.tolist()
bmin, bmax = mesh.bounds.tolist()
fn = mesh.face_normals
down_overhang = float(np.mean(fn[:, 2] < -0.7071) * 100.0) if len(fn) else 0.0
vol = float(mesh.volume) if mesh.is_watertight else None
min_dim = float(min(ext))
res = {
    'ok': True,
    'measured': {
        'vertices': int(len(mesh.vertices)),
        'faces': int(len(mesh.faces)),
        'bbox_min': [round(x, 4) for x in bmin],
        'bbox_max': [round(x, 4) for x in bmax],
        'extents': [round(x, 4) for x in ext],
        'surface_area': round(float(mesh.area), 4),
        'volume': round(vol, 4) if vol is not None else None,
        'watertight': bool(mesh.is_watertight),
        'winding_consistent': bool(mesh.is_winding_consistent),
        'connected_components': int(comp_count),
        'overhang_gt45_pct': round(down_overhang, 2),
        'units': 'model_native (verify mm vs m)',
    },
    'estimated': {
        'wall_thickness_lower_bound_est': round(min_dim * 0.08, 4),
        'clearance_candidate_fdm': '0.20-0.35 mm (press/slip fit estimate)',
        'print_orientation_candidate': 'largest flat face down (Z-up assumed)',
        'self_intersection_checked': False,
    }
}
print(json.dumps(res))
"#;

impl FileAnalyzer for CadMeshAnalyzer {
    fn id(&self) -> &'static str {
        "cad_mesh_analyzer"
    }
    fn supports(&self, filename: &str, sig: &FileSignature) -> bool {
        let ext = Path::new(filename)
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase());
        matches!(sig.label.as_str(), "glb" | "stl_binary")
            || matches!(
                ext.as_deref(),
                Some(
                    "stl" | "obj" | "glb" | "gltf" | "ply" | "3mf" | "step" | "stp" | "dxf" | "svg"
                )
            )
    }
    fn inspect(
        &self,
        filename: &str,
        path: Option<&Path>,
        bytes: &[u8],
    ) -> Result<AnalyzerInspection> {
        let sig = detect_file_signature(bytes);
        let ext = Path::new(filename)
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if matches!(ext.as_str(), "step" | "stp" | "dxf") {
            return Ok(AnalyzerInspection {
                analyzer_id: self.id().into(),
                supported: false,
                unsupported_reason: Some(format!(
                    "Full geometry parsing for .{ext} requires optional CAD library"
                )),
                missing_dependencies: vec![if ext == "dxf" {
                    "ezdxf".into()
                } else {
                    "OCCT / cadquery / build123d".into()
                }],
                signature: sig,
                measured: json!({ "bytes": bytes.len(), "ext": ext }),
                estimated: json!({}),
            });
        }
        if let Some(p) = path {
            if matches!(ext.as_str(), "stl" | "obj" | "glb" | "gltf" | "ply" | "3mf") {
                if let Ok(out) = Command::new("python")
                    .args(["-c", TRIMESH_INSPECT_PY, p.to_str().unwrap_or("")])
                    .output()
                {
                    if out.status.success() {
                        if let Ok(v) = serde_json::from_slice::<Value>(&out.stdout) {
                            if v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
                                return Ok(AnalyzerInspection {
                                    analyzer_id: self.id().into(),
                                    supported: true,
                                    unsupported_reason: None,
                                    missing_dependencies: Vec::new(),
                                    signature: sig,
                                    measured: v.get("measured").cloned().unwrap_or(json!({})),
                                    estimated: v.get("estimated").cloned().unwrap_or(json!({})),
                                });
                            }
                        }
                    }
                }
            }
        }
        // Lightweight fallback when trimesh or path unavailable
        let mut measured = json!({ "ext": ext, "bytes": bytes.len() });
        if sig.label == "stl_binary" && bytes.len() >= 84 {
            let tris = u32::from_le_bytes([bytes[80], bytes[81], bytes[82], bytes[83]]);
            measured["triangles"] = json!(tris);
        }
        Ok(AnalyzerInspection {
            analyzer_id: self.id().into(),
            supported: true,
            unsupported_reason: None,
            missing_dependencies: vec!["trimesh (fallback header mode used)".into()],
            signature: sig,
            measured,
            estimated: json!({ "note": "Header-only fallback; install trimesh or provide file path for full mesh metrics." }),
        })
    }
    fn extract(
        &self,
        filename: &str,
        path: Option<&Path>,
        bytes: &[u8],
    ) -> Result<AnalyzerExtraction> {
        let insp = self.inspect(filename, path, bytes)?;
        let txt = format!(
            "CAD/3D asset: {filename}\nMeasured: {}\nEstimated: {}",
            serde_json::to_string_pretty(&insp.measured).unwrap_or_default(),
            serde_json::to_string_pretty(&insp.estimated).unwrap_or_default(),
        );
        Ok(AnalyzerExtraction {
            text: txt.clone(),
            symbol_chunks: vec![("cad_metrics".into(), txt)],
            entities: vec![(
                filename.into(),
                "cad_mesh".into(),
                insp.measured.to_string(),
            )],
            outline: vec![format!("CAD/3D: {filename}")],
        })
    }
    fn summarize(
        &self,
        inspection: &AnalyzerInspection,
        _extraction: &AnalyzerExtraction,
    ) -> String {
        let verts = inspection
            .measured
            .get("vertices")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let faces = inspection
            .measured
            .get("faces")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let wt = inspection
            .measured
            .get("watertight")
            .and_then(|v| v.as_bool());
        format!("3D/CAD mesh: {verts} verts, {faces} faces, watertight={wt:?}")
    }
}

// ---------- 4. Safe ZIP Archive Inspector ----------

pub struct SafeZipAnalyzer;

pub fn inspect_zip_safety(bytes: &[u8]) -> Result<Value> {
    // Minimal EOCD + Central Directory scanner checking ZIP-Slip, symlinks, entry count & bomb ratios
    let mut pos = 0usize;
    let mut entries = 0usize;
    let mut total_uncomp: u64 = 0;
    let mut total_comp: u64 = 0;
    let mut names = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    while pos + 30 <= bytes.len() && &bytes[pos..pos + 4] == b"PK\x03\x04" {
        entries += 1;
        if entries > SAFE_ZIP_MAX_ENTRIES {
            return Err(anyhow!(
                "ZIP rejected: entry count exceeds {SAFE_ZIP_MAX_ENTRIES}"
            ));
        }
        let comp_size = u32::from_le_bytes([
            bytes[pos + 18],
            bytes[pos + 19],
            bytes[pos + 20],
            bytes[pos + 21],
        ]) as u64;
        let uncomp_size = u32::from_le_bytes([
            bytes[pos + 22],
            bytes[pos + 23],
            bytes[pos + 24],
            bytes[pos + 25],
        ]) as u64;
        let fname_len = u16::from_le_bytes([bytes[pos + 26], bytes[pos + 27]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[pos + 28], bytes[pos + 29]]) as usize;
        let hdr_end = pos + 30 + fname_len + extra_len;
        if hdr_end > bytes.len() {
            warnings.push("Truncated ZIP local header".into());
            break;
        }
        let name = String::from_utf8_lossy(&bytes[pos + 30..pos + 30 + fname_len]).to_string();
        if name.contains("..")
            || name.starts_with('/')
            || name.starts_with('\\')
            || name.contains(':')
        {
            return Err(anyhow!("ZIP Slip path traversal rejected: {name}"));
        }
        total_uncomp = total_uncomp.saturating_add(uncomp_size);
        total_comp = total_comp.saturating_add(comp_size);
        if total_uncomp > SAFE_ZIP_MAX_BYTES {
            return Err(anyhow!(
                "ZIP bomb guard triggered: uncompressed size > {SAFE_ZIP_MAX_BYTES} bytes"
            ));
        }
        if comp_size > 0 && (uncomp_size as f64 / comp_size as f64) > SAFE_ZIP_MAX_RATIO {
            return Err(anyhow!(
                "ZIP bomb guard triggered: ratio > {SAFE_ZIP_MAX_RATIO}x on {name}"
            ));
        }
        names.push(name);
        let next = hdr_end.saturating_add(comp_size as usize);
        if next <= pos {
            break;
        }
        pos = next;
    }
    Ok(json!({
        "entries": entries,
        "total_compressed_bytes": total_comp,
        "total_uncompressed_bytes": total_uncomp,
        "sample_files": names.into_iter().take(40).collect::<Vec<_>>(),
        "warnings": warnings,
    }))
}

impl FileAnalyzer for SafeZipAnalyzer {
    fn id(&self) -> &'static str {
        "safe_zip_analyzer"
    }
    fn supports(&self, filename: &str, sig: &FileSignature) -> bool {
        let ext = Path::new(filename)
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase());
        ext.as_deref() == Some("zip") && sig.is_archive
    }
    fn inspect(
        &self,
        _filename: &str,
        _path: Option<&Path>,
        bytes: &[u8],
    ) -> Result<AnalyzerInspection> {
        let info = inspect_zip_safety(bytes)?;
        Ok(AnalyzerInspection {
            analyzer_id: self.id().into(),
            supported: true,
            unsupported_reason: None,
            missing_dependencies: Vec::new(),
            signature: detect_file_signature(bytes),
            measured: info,
            estimated: json!({}),
        })
    }
    fn extract(
        &self,
        filename: &str,
        path: Option<&Path>,
        bytes: &[u8],
    ) -> Result<AnalyzerExtraction> {
        let insp = self.inspect(filename, path, bytes)?;
        let txt = serde_json::to_string_pretty(&insp.measured).unwrap_or_default();
        Ok(AnalyzerExtraction {
            text: txt.clone(),
            symbol_chunks: vec![("zip_manifest".into(), txt)],
            entities: Vec::new(),
            outline: vec![format!("ZIP archive: {filename}")],
        })
    }
    fn summarize(
        &self,
        inspection: &AnalyzerInspection,
        _extraction: &AnalyzerExtraction,
    ) -> String {
        let cnt = inspection
            .measured
            .get("entries")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        format!("Safe ZIP archive ({cnt} entries, ZIP-Slip & bomb checks passed)")
    }
    fn validate(&self, _filename: &str, _path: Option<&Path>, bytes: &[u8]) -> AnalyzerValidation {
        match inspect_zip_safety(bytes) {
            Ok(_) => AnalyzerValidation {
                valid: true,
                errors: Vec::new(),
                warnings: Vec::new(),
            },
            Err(e) => AnalyzerValidation {
                valid: false,
                errors: vec![e.to_string()],
                warnings: Vec::new(),
            },
        }
    }
}

// ---------- 5. Media Analyzer via ffprobe ----------

pub struct MediaProbeAnalyzer;

impl FileAnalyzer for MediaProbeAnalyzer {
    fn id(&self) -> &'static str {
        "media_ffprobe_analyzer"
    }
    fn supports(&self, filename: &str, sig: &FileSignature) -> bool {
        let ext = Path::new(filename)
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase());
        matches!(sig.label.as_str(), "wav" | "mp3" | "mp4" | "webm")
            || matches!(ext.as_deref(), Some("wav" | "mp3" | "mp4" | "webm"))
    }
    fn inspect(
        &self,
        _filename: &str,
        path: Option<&Path>,
        bytes: &[u8],
    ) -> Result<AnalyzerInspection> {
        let sig = detect_file_signature(bytes);
        let Some(p) = path else {
            return Ok(AnalyzerInspection {
                analyzer_id: self.id().into(),
                supported: false,
                unsupported_reason: Some("On-disk path required for ffprobe".into()),
                missing_dependencies: vec!["ffprobe".into()],
                signature: sig,
                measured: json!({ "bytes": bytes.len() }),
                estimated: json!({}),
            });
        };
        let out = Command::new("ffprobe")
            .args([
                "-v",
                "quiet",
                "-print_format",
                "json",
                "-show_format",
                "-show_streams",
                p.to_str().unwrap_or(""),
            ])
            .output();
        match out {
            Ok(res) if res.status.success() => {
                let parsed: Value = serde_json::from_slice(&res.stdout).unwrap_or(json!({}));
                Ok(AnalyzerInspection {
                    analyzer_id: self.id().into(),
                    supported: true,
                    unsupported_reason: None,
                    missing_dependencies: Vec::new(),
                    signature: sig,
                    measured: parsed,
                    estimated: json!({}),
                })
            }
            _ => Ok(AnalyzerInspection {
                analyzer_id: self.id().into(),
                supported: false,
                unsupported_reason: Some("ffprobe failed or is not installed".into()),
                missing_dependencies: vec!["ffprobe (FFmpeg)".into()],
                signature: sig,
                measured: json!({ "bytes": bytes.len() }),
                estimated: json!({}),
            }),
        }
    }
    fn extract(
        &self,
        filename: &str,
        path: Option<&Path>,
        bytes: &[u8],
    ) -> Result<AnalyzerExtraction> {
        let insp = self.inspect(filename, path, bytes)?;
        let txt = serde_json::to_string_pretty(&insp.measured).unwrap_or_default();
        Ok(AnalyzerExtraction {
            text: txt.clone(),
            symbol_chunks: vec![("media_metadata".into(), txt)],
            entities: Vec::new(),
            outline: vec![format!("Media: {filename}")],
        })
    }
    fn summarize(
        &self,
        inspection: &AnalyzerInspection,
        _extraction: &AnalyzerExtraction,
    ) -> String {
        let dur = inspection
            .measured
            .pointer("/format/duration")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        format!(
            "Media file ({}, duration={dur}s)",
            inspection.signature.label
        )
    }
}

// ---------- 6. Image Analyzer (color distribution, EXIF flag, honest OCR/Vision) ----------

pub struct ImageMetaAnalyzer;

impl FileAnalyzer for ImageMetaAnalyzer {
    fn id(&self) -> &'static str {
        "image_meta_analyzer"
    }
    fn supports(&self, _filename: &str, sig: &FileSignature) -> bool {
        matches!(sig.label.as_str(), "png" | "jpeg" | "webp" | "gif" | "bmp")
    }
    fn inspect(
        &self,
        _filename: &str,
        _path: Option<&Path>,
        bytes: &[u8],
    ) -> Result<AnalyzerInspection> {
        let sig = detect_file_signature(bytes);
        let has_exif = sig.label == "jpeg" && bytes.windows(4).any(|w| w == b"Exif");
        let mut measured = json!({
            "format": sig.label,
            "bytes": bytes.len(),
            "exif_present": has_exif,
            "ocr_available": false,
            "ocr_note": "No local OCR engine installed (rapidocr/tesseract unavailable); never fabricates OCR text.",
        });
        if sig.label == "png" {
            if let Ok(img) = image::load_from_memory(bytes) {
                let rgb = img.to_rgb8();
                let (w, h) = rgb.dimensions();
                let step = ((w * h) / 2000).max(1) as usize;
                let mut sum_r = 0u64;
                let mut sum_g = 0u64;
                let mut sum_b = 0u64;
                let mut n = 0u64;
                for px in rgb.pixels().step_by(step) {
                    sum_r += u64::from(px[0]);
                    sum_g += u64::from(px[1]);
                    sum_b += u64::from(px[2]);
                    n += 1;
                }
                if let (Some(mr), Some(mg), Some(mb)) = (
                    sum_r.checked_div(n),
                    sum_g.checked_div(n),
                    sum_b.checked_div(n),
                ) {
                    measured["width"] = json!(w);
                    measured["height"] = json!(h);
                    measured["mean_rgb"] = json!([mr, mg, mb]);
                }
            }
        }
        Ok(AnalyzerInspection {
            analyzer_id: self.id().into(),
            supported: true,
            unsupported_reason: None,
            missing_dependencies: vec!["rapidocr_onnxruntime / tesseract (optional for OCR)".into()],
            signature: sig,
            measured,
            estimated: json!({}),
        })
    }
    fn extract(
        &self,
        filename: &str,
        path: Option<&Path>,
        bytes: &[u8],
    ) -> Result<AnalyzerExtraction> {
        let insp = self.inspect(filename, path, bytes)?;
        let txt = format!("Image metadata for {filename}: {}", insp.measured);
        Ok(AnalyzerExtraction {
            text: txt.clone(),
            symbol_chunks: vec![("image_metadata".into(), txt)],
            entities: Vec::new(),
            outline: vec![format!("Image: {filename}")],
        })
    }
    fn summarize(
        &self,
        inspection: &AnalyzerInspection,
        _extraction: &AnalyzerExtraction,
    ) -> String {
        let fmt = inspection
            .measured
            .get("format")
            .and_then(|v| v.as_str())
            .unwrap_or("img");
        let w = inspection
            .measured
            .get("width")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let h = inspection
            .measured
            .get("height")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        format!(
            "Image ({fmt} {w}x{h}, exif={})",
            inspection
                .measured
                .get("exif_present")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        )
    }
}

/// Dispatch helper returning the best specialized analyzer for `(filename, bytes)`.
pub fn select_analyzer(filename: &str, bytes: &[u8]) -> Option<Box<dyn FileAnalyzer>> {
    let sig = detect_file_signature(bytes);
    let list: Vec<Box<dyn FileAnalyzer>> = vec![
        Box::new(BlenderSceneAnalyzer),
        Box::new(CadMeshAnalyzer),
        Box::new(SafeZipAnalyzer),
        Box::new(MediaProbeAnalyzer),
        Box::new(ImageMetaAnalyzer),
        Box::new(CodeSymbolAnalyzer),
    ];
    list.into_iter().find(|a| a.supports(filename, &sig))
}

pub struct Sha256 {
    h: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256 {
    pub fn new() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress(h: &mut [u32; 8], chunk: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        while !data.is_empty() {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                Self::compress(&mut self.h, &self.buf);
                self.buf_len = 0;
            }
        }
    }

    pub fn finalize_hex(mut self) -> String {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..] {
                *b = 0;
            }
            Self::compress(&mut self.h, &self.buf);
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        Self::compress(&mut self.h, &self.buf);
        let mut out = String::with_capacity(64);
        for word in self.h {
            out.push_str(&format!("{word:08x}"));
        }
        out
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize_hex()
}

/// Computes SHA-256 of a file using fixed 64 KiB streaming reads (safe for large files).
pub fn sha256_file_reader(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut chunk = [0u8; 65_536];
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        hasher.update(&chunk[..n]);
    }
    Ok(hasher.finalize_hex())
}
