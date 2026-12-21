# Context Manager & Structured Compaction (v0.2.0)

Implemented in dedicated crate `crates/nine-context`.

## 1. Why `compact_history()` Was Redesigned

v0.1.0 truncated older messages to a mechanical 160-character prefix, dropped tool-call context, could split `assistant(tool_calls)` from matching `tool` responses (triggering HTTP 400 on strict OpenAI backends), and had no automatic context budget enforcement.

## 2. Structured Summary Schema (`StructuredSummary`)

Compaction maintains a versioned JSON + Markdown summary capturing:

- `version`: Monotonic revision counter preserved across re-compressions
- `current_objective`: Active goal
- `completed_tasks` / `pending_tasks`
- `confirmed_decisions`
- `spec_revisions`: Structured `{ topic, previous_value, current_value, reason }` records so Japanese or English specification updates (e.g., `ポートを 8080 から 9195 に変更`, `幅=52mm`) track old → new history explicitly
- `rejected_alternatives`: Explicitly rejected designs/values so old superseded specs are never restored as active truth
- `user_requirements` / `technical_constraints`
- `modified_files`
- `important_parameters`: Key-value map updated in chronological order (latest specification wins)
- `known_issues` / `verification_results` / `next_actions`
- `source_archive_refs`: Archive IDs pointing back to verbatim SQLite records

## 3. Token Budget & 60% / 75% / 90% Policy

`ContextBudgetConfig` accounts for all prompt consumers:

1. System Prompt
2. Active Tool Schema Definitions
3. Pinned Persistent Memory
4. Workspace / Project Instructions (`AGENTS.md`, `.nine-agent-rules.md`)
5. Conversation History
6. Retrieved Memory
7. Tool Results
8. Reserved Output Tokens (default `4,096`)

### Conservative Estimation

Because local GGUF tokenizers vary by model and NINE-Core does not expose a `/tokenize` proxy endpoint yet, `estimate_text_tokens` uses a **conservative, CJK-aware heuristic** (`~1.05` tokens per CJK/Kana char, `~0.28` tokens per ASCII char + framing overhead) and explicitly marks `TokenBudgetReport.is_estimated = true`.

### Configurable Thresholds (`ContextBudgetConfig`)

| Ratio of Effective Budget | Action (`BudgetAction`) | Behavior |
|---:|---|---|
| `< 60%` | `None` | No modification. |
| `>= 60%` | `PreventiveTidy` | Archives oversized tool outputs (`> 4,000 chars` by default) verbatim to SQLite `archived_messages` and replaces inline body with a compact head/tail preview + `archive_id="..."`. |
| `>= 75%` | `CompressHistory` | Runs non-destructive structured compaction keeping recent logical groups intact (`keep_tail_groups`, default `6`). |
| `>= 90%` | `ForceBudgetTrim` | Forces tighter tail retention (`keep_tail_groups = 2`) to avoid overflowing the backend context limit. |

## 4. Atomic Tool-Call Grouping & Non-Destructive Archiving

- `group_messages_atomically(&[ChatMessage])` binds every `assistant` message containing `tool_calls` with all matching `role: "tool"` messages into an indivisible `LogicalGroup`.
- Compaction slices exclusively at `LogicalGroup` boundaries and verifies `verify_tool_call_integrity` afterward.
- Before removing any drained message or oversized tool output from active history, `AgentStore::archive_message` persists the full JSON message into SQLite `archived_messages`.
- Both the LLM (via the built-in `context_retrieve` tool) and the Web UI (`GET /api/archive/{archive_id}`) can retrieve the exact verbatim original text at any time.

## 5. Non-Recursive Summarization & Safe Fallback

- When an LLM summarizer closure is provided, `compact_messages` issues at most ONE single-shot summarization request (strictly non-recursive; never triggers nested compaction).
- If the LLM call fails, times out, or returns invalid JSON, `compact_messages` falls back deterministically to `extract_deterministic_summary` (merging with `previous_summary`) without ever corrupting or losing existing conversation messages.
