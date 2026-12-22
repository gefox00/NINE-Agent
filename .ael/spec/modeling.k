import ael
import ael.impl
import ael.ref as ref

# SEPT Organic Modeling Backend Integration Contract (AEL).
# Covers Blender Native, Blender Agent Bridge (out-of-tree GPL-3.0), sand3d (Apache-2.0), and SolidCraft.

ael.Component("modeling_backend_router") {
    title = "Modeling Backend Router & Clean Room Contract"
    statement = "Routes high-level semantic modeling specs across verified local backends without bundling GPL-3.0 code or violating Clean Room asset rules."
    description = "Supports five workflow modes: generate, reference, modify, assemble, reuse. Technical documentation retrieval via RAG is allowed in Clean Room modes; reusing existing 3D meshes is blocked."
    runtime = "in_process_rust_crate"
    preserves = [
        ref.invariant("modeling_license_isolation"),
        ref.invariant("modeling_clean_room_no_mesh_reuse"),
        ref.invariant("modeling_verified_capabilities_only"),
        ref.invariant("modeling_bounded_subprocess_timeout"),
    ]
}

ael.Invariant("modeling_license_isolation") {
    title = "Strict GPL-3.0 out-of-tree isolation"
    statement = "Zero GPL-3.0 source from blender-agent-bridge or Blender is copied into MIT NINE-Agent."
    description = "BAB runs solely via out-of-tree .nine-agent/backends/blender-agent-bridge/ subprocess; sand3d (Apache-2.0) runs in isolated .nine-agent/venvs/sand3d/."
    scope = [ref.component("modeling_backend_router")]
}

ael.Invariant("modeling_clean_room_no_mesh_reuse") {
    title = "Clean Room blocks existing 3D meshes"
    statement = "In generate and reference modes, known pre-existing meshes (Kohaku_*.blend, fox_model.glb, SEPT-B003.glb, blender_ez8_224140.glb) are rejected."
    description = "Technical docs and verified API recipes remain accessible via RAG."
    scope = [ref.component("modeling_backend_router")]
}

ael.Invariant("modeling_verified_capabilities_only") {
    title = "Capabilities reflect real on-disk probes"
    statement = "probe_modeling_capabilities checks actual executable/venv/adapter presence before advertising a backend."
    description = "No unverified or absent API is registered as available."
    scope = [ref.component("modeling_backend_router")]
}

ael.Invariant("modeling_bounded_subprocess_timeout") {
    title = "Subprocess execution is bounded and cancellable"
    statement = "modeling_compile_semantic enforces kill_on_drop(true), CancellationToken abort, 180s wall timeout, and workspace output containment."
    description = "Prevents orphaned Blender/Python processes and writes outside workspace."
    scope = [ref.component("modeling_backend_router")]
}

ael.Operation(ref.component("modeling_backend_router"), "route_modeling_task") {
    title = "Route modeling request to optimal backend(s)"
    statement = "Selects primary, optional polish, and fallback backend deterministically from live capabilities."
    description = "Zero LLM cost; honors Generate/Reference/Modify/Assemble/Reuse."
    pre = ["prompt is non-empty"]
    post = ["BackendRoute references available backends or falls back to blender_native"]
    errors = {}
    preserves = [
        ref.invariant("modeling_verified_capabilities_only"),
        ref.invariant("modeling_clean_room_no_mesh_reuse"),
    ]
}

ael.Operation(ref.component("modeling_backend_router"), "modeling_compile_semantic") {
    title = "Compile semantic shape via BAB SDF or sand3d"
    statement = "Translates compact semantic shape specs into watertight GLB/BLEND outputs via MIT adapters."
    description = "Enforces Clean Room check and workspace path containment before spawning adapter."
    pre = ["backend is blender_agent_bridge or sand3d", "semantic_spec passes Clean Room check"]
    post = ["returns measured vertex/face/non-manifold/boundary stats and SHA-256"]
    errors = {}
    preserves = [
        ref.invariant("modeling_license_isolation"),
        ref.invariant("modeling_clean_room_no_mesh_reuse"),
        ref.invariant("modeling_bounded_subprocess_timeout"),
    ]
}

impl.Bind(ref.component("modeling_backend_router")) {
    owns = [
        impl.glob("crates/nine-tools/src/modeling_router.rs"),
        impl.glob("scripts/bab_shape_mcp.py"),
        impl.glob("scripts/sand3d_mcp.py"),
        impl.glob("scripts/render_glb_workbench.py"),
    ]
}

impl.Bind(ref.component("modeling_backend_router").operation("route_modeling_task")) {
    code = [impl.symbol("route_modeling_task", file = "crates/nine-tools/src/modeling_router.rs", purpose = "deterministic_router")]
}

impl.Bind(ref.component("modeling_backend_router").operation("modeling_compile_semantic")) {
    code = [
        impl.symbol("ModelingCompileSemanticTool::execute_cancellable", file = "crates/nine-tools/src/modeling_router.rs", purpose = "semantic_compile"),
        impl.symbol("check_clean_room_forbidden_asset", file = "crates/nine-tools/src/modeling_router.rs", purpose = "clean_room_guard"),
    ]
}

impl.Bind(ref.invariant("modeling_license_isolation")) {
    unverified = [impl.Gap { reason = "ael CLI not installed locally; enforced by .gitignore (.nine-agent/) and MIT subprocess adapters." }]
}

impl.Bind(ref.invariant("modeling_clean_room_no_mesh_reuse")) {
    unverified = [impl.Gap { reason = "ael CLI not installed locally; verified by modeling_router::tests::test_clean_room_blocks_existing_assets_only_in_generate_reference." }]
}

impl.Bind(ref.invariant("modeling_verified_capabilities_only")) {
    unverified = [impl.Gap { reason = "ael CLI not installed locally; verified by probe_modeling_capabilities and test_router_falls_back_gracefully_when_backends_absent." }]
}

impl.Bind(ref.invariant("modeling_bounded_subprocess_timeout")) {
    unverified = [impl.Gap { reason = "ael CLI not installed locally; enforced by tokio::time::timeout + kill_on_drop(true)." }]
}
