import ael
import ael.impl
import ael.ref as ref

# nine-tui: Ratatui terminal interface.
# Depends on nine-agent-core, nine-protocol.

ael.Component("nine_tui") {
    title = "Terminal user interface"
    statement = "Provides the Ratatui TUI for interactive agent sessions."
    description = "Owns terminal rendering, lag recovery, sequence deduplication, and Ctrl+X cancellation."
    runtime = "in_process_rust_crate"
}

ael.Operation(ref.component("nine_tui"), "run_tui") {
    title = "Run the TUI"
    statement = "Starts the interactive terminal interface bound to a runtime."
    description = "run_tui takes an Arc<AgentRuntime> and drives the event loop until exit."
    pre = ["runtime is initialized"]
    post = ["TUI exits cleanly and restores the terminal"]
    errors = {}
}

impl.Bind(ref.component("nine_tui")) {
    owns = [impl.glob("crates/nine-tui/src/**")]
}

impl.Bind(ref.component("nine_tui").operation("run_tui")) {
    code = [impl.symbol("run_tui", file = "crates/nine-tui/src/lib.rs", purpose = "entrypoint")]
}
