import ael
import ael.impl
import ael.ref as ref

# nine-context: context budget and compaction.
# Depends on nine-protocol, nine-memory.

ael.Component("nine_context") {
    title = "Context management"
    statement = "Manages context budgets and compacts message history without splitting tool calls."
    description = "Owns CJK-aware budget evaluation at 60/75/90 percent thresholds, atomic tool-call grouping, and verbatim archiving to SQLite."
    runtime = "in_process_rust_crate"
    preserves = [ref.invariant("no_split_tool_calls")]
}

ael.Invariant("no_split_tool_calls") {
    title = "No split tool calls during compaction"
    statement = "Compaction never separates an assistant tool_calls message from its matching tool responses."
    description = "Tool-call groups are atomic units for compaction and cancellation. A group is kept whole or archived whole."
    scope = [ref.component("nine_context")]
}

impl.Bind(ref.invariant("no_split_tool_calls")) {
    unverified = [impl.Gap { reason = "No dedicated verifier test yet; enforced by compact_messages grouping logic and nine-context tests." }]
}

ael.Operation(ref.component("nine_context"), "compact_messages") {
    title = "Compact messages"
    statement = "Compacts message history within budget while preserving tool-call groups."
    description = "compact_messages evaluates the budget, archives verbatim overflow, and summarizes when needed without splitting tool-call groups."
    pre = ["messages form complete tool-call groups"]
    post = ["Compacted history fits the budget and preserves group atomicity"]
    errors = {}
    preserves = [ref.invariant("no_split_tool_calls")]
}

impl.Bind(ref.component("nine_context")) {
    owns = [impl.glob("crates/nine-context/src/**")]
}

impl.Bind(ref.component("nine_context").operation("compact_messages")) {
    code = [impl.symbol("ContextManager::compact_messages", file = "crates/nine-context/src/lib.rs", purpose = "entrypoint")]
}
