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

ael.Operation(ref.component("nine_cli"), "reasoning_effort") {
    title = "Accept NINE-Core reasoning_effort values"
    statement = "The --reasoning-effort flag accepts exactly the values NINE-Core normalizes (default, none, off, low, medium, high, xhigh) and forwards the value verbatim into chat_template_kwargs."
    description = "SELF-IMPROVEMENT-001: previously only low..xhigh were accepted, so none/off/default were rejected at parse time even though NINE-Core (engine_config.py VALID_REASONING_EFFORTS) normalizes them. Unknown values remain rejected by clap."
    pre = ["--reasoning-effort is given a value"]
    post = ["Accepted values reach ClientConfig::reasoning_effort unchanged; unknown values fail parsing"]
    errors = {}
}

ael.Invariant("cli_reasoning_effort_matches_core") {
    title = "CLI reasoning_effort set mirrors NINE-Core"
    statement = "The clap value_parser set for --reasoning-effort equals NINE-Core's VALID_REASONING_EFFORTS."
    description = "Prevents the CLI from rejecting values the backend accepts (or accepting values the backend would reject)."
    scope = [ref.component("nine_cli")]
}
impl.Bind(ref.component("nine_cli")) {
    owns = [impl.glob("crates/nine-cli/src/**")]
}
