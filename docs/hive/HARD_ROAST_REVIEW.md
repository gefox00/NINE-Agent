# PROJECT SEPT — HIVE Hard Roast Review

Honest engineering critique of `feat/hive-v1` based strictly on live `NINE-Core` execution traces (`team_90622377`, `team_2f3a1c85`, `team_2a08cabb`, `team_b866e4c7`, `team_d652e7bb`) and source audit.

## Defects Found & Fixed During Live Testing
1. **Failure metric erasure (`d0b2527`)**: `AgentResult::failed()` zeroed out `prompt_tokens`, `completion_tokens`, `inference_wait_ms`, and `tool_wait_ms` when `max_steps_per_agent` triggered (Bench B-pre showed `tool_wait_ms=0` even though `developer_11de7a` waited `1,813 ms`). Fixed to preserve all measured fields.
2. **Missing tool telemetry (`d0b2527`)**: `AgentSnapshot.metadata` stayed `{}` so operators could not inspect which tools subagents ran. Fixed by recording `tools_called`.
3. **Final-step tool waste (`d0b2527`)**: Subagents could burn step `N/N` calling another tool instead of emitting a final answer. Fixed by passing `active_tools = &[]` and a synthesis nudge on the final step.

## Open Issues & Architectural Weaknesses (To Fix Next)

### HR-HIVE-01 (P1): Fan-out Review Barrier Race (Observed Live in Bench E)
- **Evidence (`team_d652e7bb`, `seq=9..11`)**: `reviewer_c3fa2e` and `qa_ea1b3d` ran concurrently against Draft 1 of `execute`. At `seq=9`, `reviewer_c3fa2e` returned `REVISE` and immediately moved `execute` to `Ready`; `developer_b205a4` started at `seq=10` **while `qa_ea1b3d` was still running**. At `seq=11`, `qa_ea1b3d` also returned `REVISE`, bumping `retry_count` to `2` and overwriting `execute`'s status while `developer_b205a4` was mid-flight.
- **Fix needed**: Add a review-barrier wait so `request_revision` only re-readies `target_tid` once ALL active verifier nodes targeting `target_tid` have reached terminal states (aggregating all defects into a single revision brief).

### HR-HIVE-02 (P1): Dependency Summary Truncation at 1,200 chars (Observed Live in Bench C)
- **Evidence (`team_2a08cabb`)**: `build_dependency_brief()` clipped `research_primary` (`4,484 B`) and `research_community` (`6,011 B`) to `1,200` chars. `analyst_ba8490` honestly noted that LangGraph official URLs and part of OpenAI's built-in session list were truncated and refused to fabricate them.
- **Fix needed**: Expose a read-only `hive_read_artifact(artifact_id)` tool to subagents and/or preserve `## Verified Evidence` URL bullets intact inside compact briefs.

### HR-HIVE-03 (P1): Fail-Open VCC Protection in `creative_tools.rs` (Found Live by Bench F!)
- **Evidence (`team_b866e4c7`)**: Both `reviewer_2976b4` and `qa_a417a5` independently found that `read_vcc_user_projects()` in `crates/nine-tools/src/creative_tools.rs` (L85–104) returns `Vec::new()` if `LOCALAPPDATA` or VCC settings JSON cannot be read, making `is_protected_vcc_project()` fail-open. No non-ignored test covers VCC refusal for `unity_batch_run`/`vrc_world_scaffold`.
- **Fix needed**: Make unreadable VCC settings fail-closed (require explicit isolated temp allowlist) and add unit tests covering refusal paths. (Kept out of `feat/hive-v1` commits to avoid mixing unrelated uncommitted `creative_tools.rs` changes.)

### HR-HIVE-04 (P2): Subagent Token Overhead on Multi-Wave `team` Runs
- **Evidence**: `Bench F` consumed `72,469` tokens (2 agents, 27 turns) and `Bench E` hit `90,275 / 96,000` tokens (6 agents, 59 turns) because each role re-sends full category tool schemas (`Core`/`Filesystem`/`Research`) across every step.
- **Fix needed**: Narrow per-role tool allowlists further (e.g., `Analyst` does not need `context_retrieve` without `archive_id`s; `Bench C` saw `analyst_ba8490` call `context_retrieve` twice uselessly) and tune `DEFAULT_AGENT_MAX_STEPS` / schema compaction.

### HR-HIVE-05 (P2): Unvalidated `.ael/spec/hive.k` & Mixed Working Tree
- **Status**: `ael` CLI is not installed locally, so `.ael/spec/hive.k` was not mechanically verified.
- **Git hygiene**: `crates/nine-web/src/lib.rs` and `crates/nine-web/assets/{index.html,app.js,mobile.html,mobile.js}` already carried uncommitted edits from earlier Web Search & Creative Toolchain work; therefore only pure-HIVE files were committed on `feat/hive-v1`. Those 5 shared UI/router wiring files remain uncommitted in the working tree awaiting review/merge of the earlier workstreams.

### HR-HIVE-06 (P3): Raw glTF Import Splits Normals / Inflates `non_manifold`
- **Evidence (Bench D)**: Importing `.glb` directly into Blender without vertex welding reports inflated `non_manifold` counts (`14,860` on `blender_ez8_224140.glb`), so QA scripts must distinguish raw split-normal import edges from welded manifold topology.

## Residual Risks
- **Single-slot LLM latency**: With `NINE-Core parallel=1`, heavy multi-agent waves still serialize LLM turns (Bench F: `125.9 s` summed inference wait across 2 agents). Parallelism pays off most on I/O-heavy tools (Web/SearXNG, headless Blender, file reads).
- **Model-level autonomy**: Muse Glimmer occasionally invokes redundant read/search calls (`Developer` in Bench B-pre; `Analyst` calling `context_retrieve`). Tighter role tool subsets + prompt caps mitigate this but do not eliminate it.
- **No dynamic runtime re-planning**: `TaskDag` supports `reassign_role` and `request_revision` programmatically, but the LLM `Orchestrator` does not yet emit dynamic mid-run DAG mutations via JSON tool call.
