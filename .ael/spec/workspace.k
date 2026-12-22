import ael
import ael.impl
import ael.ref as ref

# Workspace-level ownership for files not owned by a per-crate spec file.
# Component definitions live in their own spec files (protocol.k, agent-core.k, ...).

ael.Component("workspace_scripts") {
    title = "Workspace scripts and skills"
    statement = "Owns build scripts, benchmarks, and local skills."
    description = "PowerShell/Python helper scripts and skill definitions at the repository root."
    runtime = "in_process_rust_crate"
}

impl.Bind(ref.component("workspace_scripts")) {
    owns = [impl.glob("scripts/**"), impl.glob("skills/**")]
}
