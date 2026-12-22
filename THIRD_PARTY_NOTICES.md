# Third-Party Notices & OSS Architecture References

## Architecture & Design Inspiration (Clean-Room Rust Implementation)

Project NINE-Agent was designed from scratch in Rust after directly inspecting the public source repositories of the following open-source coding agents:

1. **OpenAI Codex (`openai/codex`, `codex-rs`)** — Apache-2.0
   - Reference areas: Decoupled multi-crate Rust workspace (`protocol` / `core` / `tui` / `apply-patch`), event-driven protocol stream, `*** Begin Patch` structured multi-file patch format, 3-tier approval modes (`suggest` / `auto-edit` / `full-auto`), and headless `exec --json` mode.
2. **Block Goose (`block/goose`)** — Apache-2.0
   - Reference areas: Rust workspace layout for local-first AI agents, MCP (Model Context Protocol) tool integration, persistent memory/session storage, and `axum`/`clap` service structure.
3. **OpenCode (`anomalyco/opencode`)** — MIT
   - Reference areas: Client-server multi-surface architecture (simultaneous TUI + Web IDE over local HTTP/WebSocket), SQLite-backed session persistence and resume, and native browser automation integration.
4. **Cline (`cline/cline`)** — Apache-2.0
   - Reference areas: Automatic file checkpoints & one-click rollback (`/undo`), inline visual screenshot/diff inspection in the UI, and explicit tool-risk approval flows.
5. **Blender Agent (`huggingface.co/spaces/suvadityamuk/blender-agent`)** — GPL-3.0 (workflow reference only; zero code copied)
   - Reference areas: High-level headless Blender 3D scene agent workflow concepts (persistent `.blend` scenes across turns, evaluated `bmesh` manifold/geometry QA & automated repair loop, orbit-camera still/MP4 rendering, and `.glb`/`.stl`/`.ply`/`.blend` export). NINE-Agent's `crates/nine-tools/src/blender_tools.rs` is an original MIT-licensed clean-room Rust implementation that invokes the user's separately installed Blender CLI executable as an external subprocess.
6. **Blender Agent Bridge (`CallMeJones/blender-agent-bridge`, v0.5.6)** — GPL-3.0-or-later (out-of-tree only; zero code copied)
   - Installed separately by the user into gitignored `.nine-agent/backends/blender-agent-bridge/`. `scripts/bab_shape_mcp.py` is an original MIT-licensed stdio MCP adapter that invokes `claude_blender.shape_program*` strictly in headless external Blender subprocesses.
7. **sand3d (`Sandflow-ai/sand3d`, v1.8.0)** — Apache-2.0
   - Installed into an isolated Python 3.13 virtual environment (`.nine-agent/venvs/sand3d/`, `bpy 5.2.6 LTS`) and wrapped via `scripts/sand3d_mcp.py` (MIT).

No GPL-licensed source code was copied into this repository.

## Rust Crate Dependencies

All Rust dependencies are managed via `Cargo.toml` / `Cargo.lock` from crates.io under permissive open-source licenses (MIT / Apache-2.0 / BSD / Zlib / ISC / Unicode-3.0 / Public Domain for bundled SQLite):

- `tokio`, `futures-util`, `async-trait` (MIT / Apache-2.0)
- `axum`, `tower-http`, `reqwest`, `tokio-tungstenite` (MIT / Apache-2.0)
- `ratatui`, `crossterm` (MIT)
- `rusqlite` + bundled SQLite (MIT / Public Domain)
- `serde`, `serde_json`, `clap`, `anyhow`, `chrono`, `uuid`, `regex`, `ignore`, `similar`, `base64`, `image` (MIT / Apache-2.0)
- `windows-sys` (MIT / Apache-2.0)
