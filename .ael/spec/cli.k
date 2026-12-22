import ael
import ael.impl
import ael.ref as ref

# nine-cli: unified command-line entry point.
# Depends on all runtime crates.

ael.Component("nine_cli") {
    title = "Command-line interface"
    statement = "Provides the unified clap CLI for tui, web, mobile, exec, doctor, tools, sessions, and memory."
    description = "Owns argument parsing, redacted rotating JSON tracing logs, and the expanded doctor diagnostics."
    runtime = "in_process_rust_crate"
}

impl.Bind(ref.component("nine_cli")) {
    owns = [impl.glob("crates/nine-cli/src/**")]
}
