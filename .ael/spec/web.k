import ael
import ael.impl
import ael.ref as ref

# nine-web: Axum desktop IDE and mobile PWA servers.
# Depends on nine-agent-core, nine-protocol.

ael.Component("nine_web") {
    title = "Web IDE and mobile PWA servers"
    statement = "Serves the desktop IDE on 127.0.0.1:9195 and the mobile PWA on 0.0.0.0:9196."
    description = "Owns HTTP/SSE endpoints, approval forwarding, and artifact serving. Session reads are read-only; mobile access requires constant-time auth."
    runtime = "in_process_rust_crate"
    preserves = [ref.invariant("no_global_active_session"), ref.invariant("read_only_session_get")]
}

ael.Invariant("read_only_session_get") {
    title = "Session GET is read-only"
    statement = "GET /api/sessions/{id} never mutates execution state."
    description = "Reading a session must not change the active session, locks, or turn state."
    scope = [ref.component("nine_web")]
}

impl.Bind(ref.invariant("read_only_session_get")) {
    unverified = [impl.Gap { reason = "No dedicated verifier test yet; enforced by read-only handler design in nine-web and session API tests." }]
}

impl.Bind(ref.component("nine_web")) {
    owns = [impl.glob("crates/nine-web/src/**"), impl.glob("crates/nine-web/assets/**"), impl.glob("crates/nine-web/examples/**")]
}
