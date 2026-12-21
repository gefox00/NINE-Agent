# Dynamic Skill System

Implemented in [skills.rs](../crates/nine-tools/src/skills.rs).

## Directory Layout (`skills/<skill-id>/`)

- `SKILL.md` — Procedure markdown loaded strictly on demand
- `manifest.json` — Metadata, triggers, dependencies, stats, lifecycle state, `revision_number`
- `README.md` / `CHANGELOG.md`
- `scripts/`, `references/`, `examples/`, `tests/`, `knowledge/`
- `.revisions/v<N>/` — Immutable snapshots for rollback

## Progressive Disclosure

Only compact summaries (`id`, `version`, `description`, `success_count`, `failure_count`) are surfaced via `skill_search` and system prompts. Full `SKILL.md` files load only via `skill_load` / `skill_inspect`.

## Lifecycle & Safety

`draft` → `sandbox_tested` → `validated` → `awaiting_approval` → `active` → `revision` → `deprecated`

- Newly created skills always start as `draft` and **never auto-activate**.
- Policy-escalation guard rejects skills attempting to alter `ApprovalMode`, bypass approvals, or disable sandboxing.
- `skill_rollback` restores any saved `.revisions/v<N>/` snapshot.
- Web API: `GET/POST /api/skills`, `GET /api/skills/{id}`, `POST /api/skills/{id}/{validate,activate,deprecate,rollback}`.
