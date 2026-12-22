# Configuration & Operational Reference (v0.2.0 / `feat/v0.3.0-integration`)

## 1. CLI Options (`nine-agent`)

```text
nine-agent [GLOBAL OPTIONS] [COMMAND]
```

### Global Options

| Flag | Env Var | Default | Description |
|---|---|---|---|
| `-w, --workspace <DIR>` | — | `.` | Workspace root directory (sandbox boundary for file/git tools) |
| `--api-base <URL>` | `NINE_AGENT_API_BASE` | `http://127.0.0.1:9191/v1` | OpenAI-compatible Chat Completions base URL |
| `--nine-core-base <URL>` | `NINE_CORE_BASE` | `http://127.0.0.1:9191` | Project NINE-Core telemetry & management base URL |
| `--api-key <KEY>` | `NINE_AGENT_API_KEY` | `nine-local` | Bearer API key (local NINE-Core accepts any non-empty value) |
| `-m, --model <NAME>` | `NINE_AGENT_MODEL` | `Muse-Glimmer-1.5-30B-INT4-Q4_K` | Model identifier sent in `/v1/chat/completions` |
| `--muse-sampling` | — | off | Send `temperature: 1.0`, `top_p: 0.95`, `top_k: 64`, and `min_p: 0.0` (disables llama.cpp's default `0.05` to match Meta `generation_config.json`). Requires a backend accepting `top_k`/`min_p`. |
| `--reasoning-effort <LEVEL>` | — | low | Set chat_template_kwargs.reasoning_effort to low, medium, high or xhigh. |
| `--max-tokens <N>` | `NINE_AGENT_MAX_TOKENS` | `4096` | Override completion `max_tokens` (recommended `>= 8192` when using `--reasoning-effort high` or `xhigh`). |
| `--mode <POLICY>` | — | `auto-edit` | Approval policy: `suggest`, `auto-edit`, or `full-auto` |
| `--exec-mode <MODE>` | `NINE_AGENT_EXEC_MODE` | `auto` | Dynamic tool selection mode: `auto`, `chat`, `coding`, `research`, `desktop`, `maker`, `maintenance`, `all_tools` |

For a manual trial with [Muse Glimmer 1.5](https://huggingface.co/meta-models/Muse-Glimmer-1.5-30B), run `nine-agent web --muse-sampling --reasoning-effort high --max-tokens 8192`. All three flags apply to the entire process and can be used independently. Without `--muse-sampling`, the client keeps `temperature: 0.15` and omits `top_p`, `top_k`, and `min_p`. With `--muse-sampling`, `min_p: 0.0` is sent explicitly so llama.cpp's built-in `0.05` default does not clip the distribution relative to Meta's `generation_config.json`. Passing `--max-tokens 8192` (or higher) avoids reasoning truncation at `high`/`xhigh` effort. Restart without the flags to restore defaults.

### Subcommands

| Command | Description |
|---|---|
| `nine-agent tui` | Launch interactive Ratatui terminal IDE (default when subcommand is omitted) |
| `nine-agent web [--host 127.0.0.1] [--port 9195] [--token <TOK>] [--mobile-port <PORT>] [--mobile-host 0.0.0.0] [--mobile-token <TOK>]` | Launch Desktop Web IDE; passing `--mobile-port` runs a dual Desktop + Smartphone server sharing the same `AgentRuntime` with mandatory token auth & QR |
| `nine-agent mobile [--host 0.0.0.0] [--port 9196] [--token <TOK>]` | Launch dedicated Smartphone PWA server (auto-generates random 128-bit hex token if omitted; reads `NINE_AGENT_MOBILE_TOKEN`) |
| `nine-agent exec "<PROMPT>" [--json]` | Run a single non-interactive coding agent task (optionally emitting NDJSON events) |
| `nine-agent doctor` | Comprehensive diagnostics: backend connectivity & capabilities, SQLite integrity & schema version, interrupted runs, MCP config, workspace disk free space, registered tools, recent log errors |
| `nine-agent tools` | List all 83 registered native Rust tools |
| `nine-agent sessions` | List saved sessions in `<workspace>/.nine-agent/agent.db` |
| `nine-agent memory [--search <Q>] [--add-title <T> --add-content <C>] [--pin]` | Query, list, or store persistent memories from the CLI |

## 2. Network Binding & Security Defaults

- **Desktop Web IDE (`web`)**: Binds to `127.0.0.1:9195` by default (loopback-only; not reachable from LAN).
- **Smartphone PWA (`mobile` or `web --mobile-port 9196`)**: Binds `--mobile-host` to `0.0.0.0` for same-Wi-Fi smartphone access and **always enforces authentication** (auto-generating a random 128-bit token if `--token` / `--mobile-token` / `NINE_AGENT_MOBILE_TOKEN` is unset). Authentication uses constant-time comparison (`subtle::ConstantTimeEq`) and accepts `Authorization: Bearer`, `HttpOnly; SameSite=Lax` cookie (`/api/auth/login` or QR magic link `/m?token=...`), or query token for WebSocket upgrade.
- To restrict the mobile server to loopback (for SSH/Tailscale tunneling), pass `--mobile-host 127.0.0.1` or `nine-agent mobile --host 127.0.0.1`.

## 3. Approval Modes & Side-Effect Classification

Dynamic tool selection (`--exec-mode`) NEVER weakens or bypasses approval policies.

| Approval Mode | `ReadOnly` | `WorkspaceEdit` | `SystemExec` (`run_command`, `pc_*`, `browser_*`, `mcp_call_tool`, `nine_core_switch_profile`) |
|---|---|---|---|
| `suggest` | Auto | Ask | Ask |
| `auto-edit` | Auto | Auto | Ask |
| `full-auto` | Auto | Auto | Auto |

- Pending approvals carry explicit `session_id`, `turn_id`, `side_effect`, and TTL (`approval_ttl_secs`, default `300s`), are single-use (duplicate resolutions rejected), and are automatically denied if the session is cancelled or deleted.
- Destructive PowerShell commands (e.g., `Remove-Item -Recurse -Force C:\`, `Format-Volume`, `bcdedit`, `shutdown`) remain blocked by the shell denylist in all modes.

## 4. Structured Logging & Privacy

- Logs are written as structured JSON lines to `<workspace>/.nine-agent/logs/nine_agent.log`.
- Size-capped rotation: `5 MiB` per file × `3` rotated files (`.log.1`..`.log.3`, max ~20 MiB).
- Controlled via environment variable `NINE_AGENT_LOG` (default: `info,hyper=warn,reqwest=warn,tungstenite=warn`).
- Automatic secret redaction masks every occurrence of `Bearer `, `token=`, `nine_agent_token=`, `api_key=`, `Authorization:`, and `Cookie:` with `[REDACTED]` before writing to disk.
- Full prompt bodies and file contents are NOT logged at default `info` level.

## 5. Workspace Data & Instruction Files

All runtime state is stored under `<workspace>/.nine-agent/`:

- `agent.db` (+ `-wal` / `-shm`): SQLite database (memories, RAG documents/chunks/FTS5, sessions, archived messages, turn runs, checkpoints)
- `agent.db.bak_v*`: Automatic pre-migration backup created before schema upgrades (`v1 -> v2 -> v3 -> v4`)
- `agents/sept/`: Sept profile files (`identity.md`, `personality.md`, `instructions.md`, `preferences.toml`)
- `upload_staging/`: Temporary chunk staging directory for resumable streaming uploads (`PUT /api/attachments/{id}/chunk/{idx}`)
- `skills/<id>/`: Dynamic Skill System packages (`SKILL.md`, `manifest.json`, `.revisions/`)
- `uploads/`: Uploaded user attachments stored safely (sanitized filenames, max 25 MiB, hydrated server-side for WS turns)
- `artifacts/`: Multi-format outputs served via `/api/artifacts/{filename}` (`.png`, `.jpg`, `.webp`, `.mp4`, `.glb`, `.gltf`, `.stl`, `.ply`, `.obj`, `.blend`; supports `?download=1`)
- `logs/nine_agent.log`: Redacted rotating structured JSON logs
- `mcp.json`: Optional external stdio MCP server registry (`{ "servers": { "name": { "command": "...", "args": [...] } } }`)

Key Web/Mobile API & slash-command additions:

- **Cross-device approvals**: `GET /api/approvals`, `POST /api/approvals/{request_id}`, `DELETE /api/approvals/always/{tool_name}` (controlled via `interactive_approvals` state toggle)
- **File attach / analyze / learn**: `POST /api/files/upload`, `GET /api/files/uploads`, `DELETE /api/files/uploads/{name}`, `POST /api/files/analyze`, `POST /api/files/learn` (36 MiB JSON limit)
- **Hybrid RAG**: `/rag [status|search|clear]` slash command plus `GET /api/rag`, `GET /api/rag/export`, `POST /api/rag/ingest/local`, `POST /api/rag/ingest/web`, `POST /api/rag/note`, `DELETE /api/rag/doc/{id}`, `DELETE /api/rag/collection/{name}`
- **Sept v1.0 APIs**: `GET /api/sept`, `GET /api/capabilities`, `/api/attachments/{init,{id}/chunk/{idx},{id}/complete,{id}/cancel,{id}}`, `/api/knowledge{,/{id},/{id}/reindex}`, `GET /api/memory/conflicts`, `POST /api/memory/{id}/update`, `/api/skills{,/{id},/{id}/validate,{id}/activate,{id}/deprecate,{id}/rollback}`, `/api/experiences{,/{id}/verify}`
- **Slash commands**: `/sept`, `/skills`, `/exp`, `/kb [query]`, `/attach`
- **Kill switch (auth-protected on Mobile)**: `POST /api/system/cancel-all`, `POST /api/system/shutdown` (`mode`: `"agent_only"` | `"all"`)

Workspace instructions automatically injected into the system prompt (when present):

- `AGENTS.md`
- `CLAUDE.md`
- `.nine-agent/skills/*.md`
