import ael
import ael.impl
import ael.ref as ref

# PROJECT SEPT — HIVE: Collaborative Multi-Agent Architecture Specification.
# Lives inside crates/nine-agent-core/src/hive/ to avoid circular crate deps.

ael.Component("hive_runtime") {
    title = "HIVE Collaborative Multi-Agent Runtime"
    statement = "Orchestrates dynamically spawned specialist agents over a shared single-flight InferenceBackend."
    description = "Covers AgentManager/TeamHandle, 12-state AgentState machine, 13 AgentRole profiles, TaskDag, HiveMessageBus, SharedWorkspace, HiveResourceLocks, InferenceScheduler, ResourceGovernor, and independent Reviewer/QA revision loops."
    runtime = "in_process_rust_crate"
    preserves = [
        ref.invariant("hive_shared_model_weights"),
        ref.invariant("hive_single_flight_inference_release"),
        ref.invariant("hive_no_permission_escalation"),
        ref.invariant("hive_human_approval_gate"),
        ref.invariant("hive_locked_acceptance_criteria"),
        ref.invariant("hive_acyclic_task_dag"),
        ref.invariant("hive_isolated_agent_context"),
        ref.invariant("hive_bounded_governor_limits"),
        ref.invariant("hive_no_reasoning_only_completion"),
        ref.invariant("hive_verified_only_memory"),
    ]
}

ael.Invariant("hive_shared_model_weights") {
    title = "Single shared model weight backend"
    statement = "Subagents share one Arc<dyn InferenceBackend> and never trigger duplicate model loading."
    description = "Model weights remain loaded once in NINE-Core (parallel=1); HiveRuntime distributes access strictly via InferenceScheduler."
    scope = [ref.component("hive_runtime")]
}

ael.Invariant("hive_single_flight_inference_release") {
    title = "Release inference slot before tool execution"
    statement = "InferencePermit is dropped immediately after chat_stream_boxed returns, before any external tool runs."
    description = "Ensures external I/O (SearXNG, Blender, Unity, filesystem) overlaps cleanly with another agent's LLM turn."
    scope = [ref.component("hive_runtime")]
}

ael.Invariant("hive_no_permission_escalation") {
    title = "Monotonic least-privilege child permissions"
    statement = "Child agent permissions are a strict intersection of parent permissions and role defaults."
    description = "PermissionSet::derive_child never grants a permission, category, or ToolRisk tier absent from its parent."
    scope = [ref.component("hive_runtime")]
}

ael.Invariant("hive_human_approval_gate") {
    title = "Human-approval-gated permissions stay denied"
    statement = "Approval-gated capabilities (VrcUpload, PaidApi, ProductionChange, ExternalPublish, AuthChange, ProtectedSpecEdit, DestructiveFs, SecretEgress) are never auto-granted to subagents."
    description = "tool_allowed_for_permissions unconditionally rejects vrc_upload* and requires_human_approval() flags."
    scope = [ref.component("hive_runtime")]
}

ael.Invariant("hive_locked_acceptance_criteria") {
    title = "Workers cannot alter locked acceptance criteria"
    statement = "TaskDag::update_criteria rejects edits once criteria_locked is true."
    description = "Criteria freeze at insertion or start so workers cannot relax evaluation rules."
    scope = [ref.component("hive_runtime")]
}

ael.Invariant("hive_acyclic_task_dag") {
    title = "Task DAG remains acyclic with deadlock detection"
    statement = "Every TaskDag insertion and checkpoint load runs Kahn cycle detection."
    description = "Self-dependencies and cycles are rejected atomically before mutating DAG state."
    scope = [ref.component("hive_runtime")]
}

ael.Invariant("hive_isolated_agent_context") {
    title = "Isolated per-agent conversation contexts"
    statement = "Each subagent starts with a fresh message list containing only role rules, locked task brief, and compact dependency summaries/artifact refs."
    description = "Parent transcripts and sibling reasoning traces are never cloned verbatim into child agents."
    scope = [ref.component("hive_runtime")]
}

ael.Invariant("hive_bounded_governor_limits") {
    title = "Immutable resource governor caps"
    statement = "ResourceGovernor caps concurrent agents, total agents, delegation depth, tasks, retries, tokens, wall time, tool calls, external API calls, RAM/VRAM, and cost ($0.00 default)."
    description = "Subagents hold no mutable handle to relax GovernorLimits."
    scope = [ref.component("hive_runtime")]
}

ael.Invariant("hive_no_reasoning_only_completion") {
    title = "Reasoning-only outputs never mark Completed"
    statement = "Responses with empty final content and zero tool calls trigger one bounded nudge and otherwise fail with incomplete_response."
    description = "Prevents premature completion bugs observed with Muse Glimmer reasoning-only turns."
    scope = [ref.component("hive_runtime")]
}

ael.Invariant("hive_verified_only_memory") {
    title = "Only independently verified artifacts persist to long-term memory"
    statement = "Worker artifacts start PendingReview and transition to Verified only on Reviewer/QA PASS."
    description = "Unverified or rejected outputs never pollute SQLite memories."
    scope = [ref.component("hive_runtime")]
}

ael.Operation(ref.component("hive_runtime"), "run_team") {
    title = "Execute a HIVE team DAG"
    statement = "Runs ready DAG nodes concurrently while keeping LLM calls single-flight and enforcing review/revision loops."
    description = "Supports Single short-circuit (zero subagents), Assisted, Research, Review, and Team execution modes."
    pre = ["spec.dag passes Kahn acyclic check"]
    post = ["TeamRunOutcome summarizes final DAG, agents, artifacts, messages, governor, scheduler, and measured waits"]
    errors = {}
    preserves = [
        ref.invariant("hive_shared_model_weights"),
        ref.invariant("hive_single_flight_inference_release"),
        ref.invariant("hive_no_permission_escalation"),
        ref.invariant("hive_human_approval_gate"),
        ref.invariant("hive_locked_acceptance_criteria"),
        ref.invariant("hive_acyclic_task_dag"),
        ref.invariant("hive_isolated_agent_context"),
        ref.invariant("hive_bounded_governor_limits"),
        ref.invariant("hive_no_reasoning_only_completion"),
        ref.invariant("hive_verified_only_memory"),
    ]
}

ael.Operation(ref.component("hive_runtime"), "scheduler_acquire") {
    title = "Acquire single-flight priority inference slot"
    statement = "Grants exclusive LLM backend access ordered by InferencePriority then FIFO sequence."
    description = "Cancelling wait removes ticket cleanly and wakes remaining waiters via Notify."
    pre = ["agent holds valid CancellationToken"]
    post = ["InferencePermit released on Drop immediately after generation"]
    errors = {}
    preserves = [ref.invariant("hive_single_flight_inference_release"), ref.invariant("hive_shared_model_weights")]
}

ael.Operation(ref.component("hive_runtime"), "control_team") {
    title = "Pause, resume, cancel, stop agent, or retry task"
    statement = "Exposes explicit operator controls with parent-to-child CancellationToken propagation."
    description = "Never leaves orphaned child agents running after cancel_team."
    pre = ["team_id or agent_id refers to registered handle"]
    post = ["state transitions atomically under TeamHandle locks"]
    errors = {}
    preserves = [ref.invariant("hive_bounded_governor_limits")]
}

impl.Bind(ref.component("hive_runtime")) {
    owns = [impl.glob("crates/nine-agent-core/src/hive/**")]
}

impl.Bind(ref.component("hive_runtime").operation("run_team")) {
    code = [
        impl.symbol("HiveRuntime::run_team", file = "crates/nine-agent-core/src/hive/runtime.rs", purpose = "dag_orchestrator"),
        impl.symbol("HiveRuntime::execute_agent_task", file = "crates/nine-agent-core/src/hive/runtime.rs", purpose = "isolated_worker"),
        impl.symbol("HiveResourceLocks::lock_for_tool", file = "crates/nine-agent-core/src/hive/runtime.rs", purpose = "resource_locking"),
        impl.symbol("PermissionSet::derive_child", file = "crates/nine-agent-core/src/hive/types.rs", purpose = "permission_subsetting"),
        impl.symbol("ResourceGovernor::try_acquire_agent", file = "crates/nine-agent-core/src/hive/governor.rs", purpose = "budget_enforcement"),
        impl.symbol("TaskDag::validate_acyclic", file = "crates/nine-agent-core/src/hive/dag.rs", purpose = "kahn_cycle_guard"),
        impl.symbol("SharedWorkspace::publish_bytes", file = "crates/nine-agent-core/src/hive/workspace.rs", purpose = "artifact_registry"),
        impl.symbol("HiveMessageBus::emit", file = "crates/nine-agent-core/src/hive/protocol.rs", purpose = "structured_protocol"),
    ]
}

impl.Bind(ref.component("hive_runtime").operation("scheduler_acquire")) {
    code = [impl.symbol("InferenceScheduler::acquire", file = "crates/nine-agent-core/src/hive/scheduler.rs", purpose = "single_flight_queue")]
}

impl.Bind(ref.component("hive_runtime").operation("control_team")) {
    code = [
        impl.symbol("HiveRuntime::pause_team", file = "crates/nine-agent-core/src/hive/runtime.rs", purpose = "pause"),
        impl.symbol("HiveRuntime::resume_team", file = "crates/nine-agent-core/src/hive/runtime.rs", purpose = "resume"),
        impl.symbol("HiveRuntime::cancel_team", file = "crates/nine-agent-core/src/hive/runtime.rs", purpose = "cancel"),
        impl.symbol("HiveRuntime::stop_agent", file = "crates/nine-agent-core/src/hive/runtime.rs", purpose = "stop_agent"),
        impl.symbol("HiveRuntime::retry_task", file = "crates/nine-agent-core/src/hive/runtime.rs", purpose = "retry_task"),
    ]
}

impl.Bind(ref.invariant("hive_shared_model_weights")) {
    unverified = [impl.Gap { reason = "ael CLI not installed locally; enforced by single Arc<dyn InferenceBackend> field and stage3_tests::test_single_flight_inference_and_concurrent_tool_overlap." }]
}

impl.Bind(ref.invariant("hive_single_flight_inference_release")) {
    unverified = [impl.Gap { reason = "ael CLI not installed locally; verified by stage3_tests::test_single_flight_inference_and_concurrent_tool_overlap." }]
}

impl.Bind(ref.invariant("hive_no_permission_escalation")) {
    unverified = [impl.Gap { reason = "ael CLI not installed locally; verified by stage1_tests::test_state_machine_and_permission_subsetting and stage3_tests::test_permission_gate_and_resource_locks." }]
}

impl.Bind(ref.invariant("hive_human_approval_gate")) {
    unverified = [impl.Gap { reason = "ael CLI not installed locally; verified by stage3_tests::test_permission_gate_and_resource_locks." }]
}

impl.Bind(ref.invariant("hive_locked_acceptance_criteria")) {
    unverified = [impl.Gap { reason = "ael CLI not installed locally; verified by stage2_tests::test_dag_cycle_deadlock_locked_criteria_and_checkpoint." }]
}

impl.Bind(ref.invariant("hive_acyclic_task_dag")) {
    unverified = [impl.Gap { reason = "ael CLI not installed locally; verified by stage2_tests::test_dag_cycle_deadlock_locked_criteria_and_checkpoint." }]
}

impl.Bind(ref.invariant("hive_isolated_agent_context")) {
    unverified = [impl.Gap { reason = "ael CLI not installed locally; verified by stage3_tests::test_single_mode_zero_overhead_and_context_isolation." }]
}

impl.Bind(ref.invariant("hive_bounded_governor_limits")) {
    unverified = [impl.Gap { reason = "ael CLI not installed locally; verified by stage1_tests::test_governor_enforces_depth_agents_tokens_and_cost and stage3_tests::test_parent_cancel_and_governor_token_cap." }]
}

impl.Bind(ref.invariant("hive_no_reasoning_only_completion")) {
    unverified = [impl.Gap { reason = "ael CLI not installed locally; verified by stage3_tests::test_reasoning_only_output_fails_instead_of_completing." }]
}

impl.Bind(ref.invariant("hive_verified_only_memory")) {
    unverified = [impl.Gap { reason = "ael CLI not installed locally; verified by stage3_tests::test_independent_reviewer_revision_loop_and_locked_criteria." }]
}
