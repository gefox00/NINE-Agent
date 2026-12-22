import ael
import ael.impl
import ael.ref as ref

# nine-protocol: shared contracts between all crates.
# Pilot scope only; remaining crates are added after this file validates.

ael.Component("nine_protocol") {
    title = "Shared protocol contracts"
    statement = "Defines the shared contracts every crate uses to exchange turns, events, and errors."
    description = "Pure data types only; no I/O, no runtime state. All other crates depend on this crate, never the reverse."
    runtime = "in_process_rust_crate"
    satisfies = [ref.requirement("explicit_turn_request")]
    preserves = [ref.invariant("no_global_active_session")]
}

ael.Requirement("explicit_turn_request") {
    title = "Explicit turn requests"
    statement = "Every turn execution carries an explicit session and turn identity in its request."
    description = "TurnRequest carries session_id, turn_id, user_input, client_id, workspace_id, execution_mode, max_steps, and attachments. Callers must construct it explicitly; no ambient active-session state may substitute."
}

ael.Invariant("no_global_active_session") {
    title = "No global active session"
    statement = "No execution path reads a global active session identifier to route a turn."
    description = "Session routing is decided solely from the TurnRequest supplied to run_turn_request. GET /api/sessions/{id} is read-only and must not mutate execution state."
    scope = [ref.component("nine_protocol")]
}

impl.Bind(ref.invariant("no_global_active_session")) {
    unverified = [impl.Gap { reason = "No automated regression test asserts absence of a global active-session read; existing tests cover envelope serialization and classification only. Manual grep confirms active_session_id appears only in a doc comment (crates/nine-web/src/lib.rs:9), but that check is not enforced in CI." }]
}

ael.Decision("explicit_turn_request_over_global") {
    title = "Explicit requests over global state"
    statement = "Turn execution uses explicit TurnRequest values instead of a shared active session."
    rationale = "A shared active_session_id coupled concurrent PC and mobile clients and caused session mixing during switches and deletions; explicit requests isolate each turn."
    rejected_alternatives = {
        "global_active_session_id": "Caused cross-client session mixing and rollback when a session was switched or deleted mid-turn.",
        "implicit_client_context": "Client identity inferred from connection state cannot be replayed, tested, or audited deterministically.",
    }
    motivated_by = [ref.requirement("explicit_turn_request"), ref.invariant("no_global_active_session")]
    governs = [ref.component("nine_protocol")]
}

ael.Operation(ref.component("nine_protocol"), "turn_request") {
    title = "Construct a turn request"
    statement = "Builds a self-contained TurnRequest with required session and input fields."
    description = "TurnRequest::new sets session_id and user_input and leaves optional fields unset for callers to fill explicitly."
    pre = ["session_id is non-empty", "user_input is provided"]
    post = ["Returned request carries exactly the supplied session_id and user_input"]
    errors = {}
    satisfies = [ref.requirement("explicit_turn_request")]
    preserves = [ref.invariant("no_global_active_session")]
}

impl.Bind(ref.component("nine_protocol")) {
    owns = [impl.glob("crates/nine-protocol/src/**")]
}

impl.Bind(ref.component("nine_protocol").operation("turn_request")) {
    code = [impl.symbol("TurnRequest::new", file = "crates/nine-protocol/src/lib.rs", purpose = "entrypoint")]
}
