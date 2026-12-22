import ael
import ael.impl
import ael.ref as ref

# nine-memory: SQLite WAL + FTS5 persistence.
# Depends on nine-protocol only.

ael.Component("nine_memory") {
    title = "Persistent memory store"
    statement = "Stores sessions, memories, checkpoints, and RAG documents in SQLite with WAL and FTS5."
    description = "Owns schema migrations v1 to v3 with pre-migration backups and integrity checks. Persistence failures are propagated as typed errors, never swallowed."
    runtime = "in_process_rust_crate"
    preserves = [ref.invariant("no_swallowed_persistence_failures")]
}

ael.Invariant("no_swallowed_persistence_failures") {
    title = "No swallowed persistence failures"
    statement = "A persistence failure is propagated as a typed error and flagged unsaved."
    description = "Callers must not treat a failed write as success. The runtime emits PersistenceFailed and marks the session unsaved."
    scope = [ref.component("nine_memory")]
}

impl.Bind(ref.invariant("no_swallowed_persistence_failures")) {
    unverified = [impl.Gap { reason = "No dedicated verifier test yet; enforced by typed error propagation in MemoryStore and nine-memory tests." }]
}

ael.Operation(ref.component("nine_memory"), "open") {
    title = "Open the memory store"
    statement = "Opens the SQLite database, applying pending migrations with backups."
    description = "MemoryStore::open creates or migrates the database file and returns a typed error on failure."
    pre = ["db_path is writable"]
    post = ["Store is ready for reads and writes, or a typed error is returned"]
    errors = {}
}

impl.Bind(ref.component("nine_memory")) {
    owns = [impl.glob("crates/nine-memory/src/**")]
}

impl.Bind(ref.component("nine_memory").operation("open")) {
    code = [impl.symbol("AgentStore::open", file = "crates/nine-memory/src/lib.rs", purpose = "entrypoint")]
}
