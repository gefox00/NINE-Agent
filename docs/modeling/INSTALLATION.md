# Organic Modeling Backend Installation Guide

Both external modeling backends are installed strictly **out-of-tree** inside `.nine-agent/` (gitignored) to protect MIT license purity and avoid modifying the user's Steam Blender `5.3.1` installation.

## 1. Blender Agent Bridge (`v0.5.6`, `GPL-3.0-or-later`)
- **Official repo**: `https://github.com/CallMeJones/blender-agent-bridge`
- **Audited commit**: `407a7d479a377c754c3582d3f68549aaf90e81d0`
- **Install path**: `.nine-agent/backends/blender-agent-bridge/` (zero pip dependencies)
- **Headless setup** (used by `NINE-Agent` automatically):
  ```powershell
  git clone --depth 1 https://github.com/CallMeJones/blender-agent-bridge.git .nine-agent/backends/blender-agent-bridge
  ```
- **MIT stdio MCP adapter**: `scripts/bab_shape_mcp.py` (launches `blender -b --factory-startup --disable-autoexec` with `PYTHONPATH=.nine-agent/backends/blender-agent-bridge/addon`).
- **Optional GUI Add-on** (only if you want live viewport preview/commit controls inside Blender GUI): install `claude_blender-<version>.zip` from GitHub Releases or remote repo `https://callmejones.github.io/blender-agent-bridge/index.json` inside Blender `Edit > Preferences > Get Extensions`.
- **Conflict check**: Zero port/addon conflict with existing `blender_tools.rs` or Hugging Face MCP when run via headless adapter.

## 2. sand3d (`v1.8.0`, `Apache-2.0`)
- **Official repo**: `https://github.com/Sandflow-ai/sand3d`
- **Audited commit**: `b9d392fac95fc0f327190f7f816c79458b9aefff`
- **Compatibility constraint**: `pyproject.toml` pins `bpy>=5.2,<5.3` on Python `3.13` (no Python `3.12` wheel).
- **Isolated venv setup** (leaves Steam Blender `5.3.1` untouched):
  ```powershell
  uv venv .nine-agent/venvs/sand3d --python 3.13
  uv pip install --python .nine-agent/venvs/sand3d/Scripts/python.exe sand3d==1.8.0
  ```
- **Verified installed stack**: `sand3d==1.8.0`, `fingerprint=f48355196f43668b`, `bpy==5.2.6 LTS`, `numpy==2.5.5`, `94` public verbs.
- **MIT stdio MCP adapter**: `scripts/sand3d_mcp.py` (runs scripts cleanly inside `.nine-agent/venvs/sand3d/Scripts/python.exe`).

## 3. MCP Registration (`.nine-agent/mcp.json`)
Add `bab` and `sand3d` entries (see [mcp.example.json](mcp.example.json)) while keeping `huggingface` enabled and Unity MCP servers disabled until Editor plugin consent.
