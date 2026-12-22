import ael
import ael.impl
import ael.ref as ref

# nine-agent-core: turn execution runtime.
# Depends on nine-protocol, nine-memory, nine-tools, nine-context, nine-core-client.

ael.Component("nine_agent_core") {
    title = "Agent runtime"
    statement = "Executes turns from explicit TurnRequest values and emits sequenced events."
    description = "Owns the turn loop, per-session locks, approval handling, and crash recovery. Never reads a global active session."
    runtime = "in_process_rust_crate"
    satisfies = [ref.requirement("explicit_turn_request")]
    preserves = [ref.invariant("no_global_active_session"), ref.invariant("no_auto_replay_side_effects")]
}

ael.Invariant("no_auto_replay_side_effects") {
    title = "No auto-replay of side-effecting tools"
    statement = "Crash recovery never replays a side-effecting tool call automatically."
    description = "Interrupted turns are surfaced as Interrupted; side-effecting tools require fresh approval before re-execution."
    scope = [ref.component("nine_agent_core")]
}

impl.Bind(ref.invariant("no_auto_replay_side_effects")) {
    unverified = [impl.Gap { reason = "No dedicated verifier test yet; enforced by run_turn_request review and crash-recovery tests in nine-agent-core." }]
}

ael.Operation(ref.component("nine_agent_core"), "run_turn_request") {
    title = "Run a turn request"
    statement = "Executes one turn described by an explicit TurnRequest and returns its outcome."
    description = "run_turn_request routes solely from the supplied TurnRequest. Session and resource locks are held only around state access, never across network, tool, or approval I/O."
    pre = ["req carries a non-empty session_id and user_input"]
    post = ["TurnOutcome is returned or a typed error is propagated"]
    errors = {}
    satisfies = [ref.requirement("explicit_turn_request")]
    preserves = [ref.invariant("no_global_active_session"), ref.invariant("no_auto_replay_side_effects")]
}

impl.Bind(ref.component("nine_agent_core")) {
    owns = [impl.glob("crates/nine-agent-core/src/**")]
}

impl.Bind(ref.component("nine_agent_core").operation("run_turn_request")) {
    code = [impl.symbol("AgentRuntime::run_turn_request", file = "crates/nine-agent-core/src/lib.rs", purpose = "entrypoint")]
}
