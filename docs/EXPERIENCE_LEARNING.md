# Experience Learning

Implemented in [experience.rs](../crates/nine-memory/src/experience.rs) (`experiences` table in SQLite schema v4). Does **not** modify LLM weights.

## Lifecycle States

`proposed` → `unverified` → `tested` → `verified` (plus `rejected`, `deprecated`).

## Repeated-Error Detection

`compute_error_signature(error_text)` normalizes volatile digits/punctuation into a deterministic FNV-1a signature (`err_<16hex>`). When the same signature occurs ≥ 2 times within a workspace, `experience_detect_repeated_error` flags `repeated = true` and returns:
- `failed_methods`: approaches previously tied to `rejected`/`unverified`/`proposed` outcomes.
- `verified_fixes`: fixes previously tied to `verified`/`tested` outcomes.

## Tools & API

- Tools: `experience_search`, `experience_record`, `experience_verify`, `experience_compare`
- Slash command: `/exp <query>`
- Web API: `GET/POST /api/experiences`, `POST /api/experiences/{id}/verify`
