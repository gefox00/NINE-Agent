# Sept（セプト）— Agent Profile & Prompt Precedence

Sept（セプト）is the display name and behavioral profile for Project NINE-Agent without renaming existing repositories, APIs, or crates.

## Profile Files

Initialized lazily (never overwriting user edits) under `<workspace>/.nine-agent/agents/sept/`:

| File | Purpose |
|---|---|
| `identity.md` | Identity & local-first mission statement |
| `personality.md` | Tone, conciseness, honesty rules |
| `instructions.md` | Core operating guidance (untrusted data, citations, verification) |
| `preferences.toml` | `display_name`, `japanese_name`, `agent_id`, `role`, `language`, `auto_rag`, `show_citations`, `show_active_skills` |

Implemented in [sept.rs](../crates/nine-agent-core/src/sept.rs).

## Prompt Precedence (Highest -> Lowest)

1. **System Safety & Approval Policy** (`ApprovalMode`, workspace containment, denylists) — enforced strictly in Rust code and **immutable** by profile files or skills.
2. **Project Rules** (`AGENTS.md`, `CLAUDE.md`, `.nine-agent/rules.md`).
3. **Sept Profile** (`identity.md`, `personality.md`, `instructions.md`).
4. **Verified Pinned Memory & Active Skill Summaries** (progressive disclosure only).
5. **Untrusted Retrieved Knowledge** (`<untrusted_reference>` XML-wrapped excerpts).

## Inspection & Endpoints

- Slash command (TUI / CLI / Web / Mobile): `/sept`
- REST API: `GET /api/sept`
