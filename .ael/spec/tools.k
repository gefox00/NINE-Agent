import ael
import ael.impl
import ael.ref as ref

# nine-tools: native tool registry and execution.
# Depends on nine-protocol.

ael.Component("nine_tools") {
    title = "Tool registry and execution"
    statement = "Registers and executes native Rust tools with deterministic schemas and durable checkpoints."
    description = "Owns tool dispatch, ExecutionMode selection, checkpoint stack, and MCP/browser/Blender integrations. Side-effecting tools require approval before execution."
    runtime = "in_process_rust_crate"
    preserves = [ref.invariant("no_auto_replay_side_effects")]
}

ael.Operation(ref.component("nine_tools"), "register") {
    title = "Register a tool"
    statement = "Adds a tool implementation to the registry under its declared schema."
    description = "ToolRegistry::register stores an Arc<dyn AgentTool>. Schemas are cached and deterministic."
    pre = ["tool implements AgentTool"]
    post = ["Tool is discoverable by name and schema"]
    errors = {}
}

impl.Bind(ref.component("nine_tools")) {
    owns = [impl.glob("crates/nine-tools/src/**")]
}

impl.Bind(ref.component("nine_tools").operation("register")) {
    code = [impl.symbol("ToolRegistry::register", file = "crates/nine-tools/src/lib.rs", purpose = "entrypoint")]
}

# Web Search Infrastructure (Router, Providers, Failover, Untrusted Data Boundary)

ael.Invariant("search_failure_never_reported_as_success") {
    title = "Web search failures must never look like successful empty results"
    statement = "When every configured search provider fails or returns zero results, web_search and web-only rag_research return an explicit error status (`ok = false`, `ToolOutput::err`)."
    severity = "high"
}

ael.Component("web_search_router") {
    title = "Multi-provider web search router"
    statement = "Routes web/code/academic/image/3D queries across configured and public APIs with normalization, deduplication, retry/backoff, secret redaction, and circuit breakers."
    description = "Supports local self-hosted SearXNG (HTTP or local nine-searxng docker exec on WSL2 mirrored hosts), Brave Search, Tavily (opt-in via env keys), plus free keyless APIs (Qiita, Zenn, Hacker News, Stack Overflow, MDN, Hugging Face, GitHub REST, arXiv Atom, OpenAlex, Wikipedia JA/EN, Wikimedia Commons images, Wikipedia Page Images) and bot-challenge-aware DuckDuckGo HTML fallback (never bypasses CAPTCHAs or anti-bot challenges). External fetched content is wrapped in <untrusted_reference>."
    runtime = "in_process_rust_crate"
    preserves = [ref.invariant("search_failure_never_reported_as_success")]
}

ael.Operation(ref.component("web_search_router"), "search") {
    title = "Route and normalize web search"
    statement = "Executes provider failover or multi-provider merge according to SearchKind and provider health."
    pre = ["query is non-empty", "anti-bot challenges are never bypassed"]
    post = ["URLs are normalized and deduplicated", "secrets are redacted from error messages and status snapshots"]
    errors = {
        "AllProvidersFailed": "Returned explicitly as ok=false and ToolOutput::err when no provider succeeds"
        "BotChallenge": "Opens circuit breaker immediately and falls back to legitimate APIs"
        "AuthFailed": "Opens circuit breaker and redacts credentials"
        "RateLimited": "Opens short cooldown circuit breaker and falls back"
    }
}

ael.Operation(ref.component("web_search_router"), "status_snapshot") {
    title = "Inspect masked provider health"
    statement = "Returns provider configuration flags, circuit breaker state, latency, counts, and redacted error summaries."
    pre = ["none"]
    post = ["no API keys or tokens appear in output"]
    errors = {}
}

impl.Bind(ref.component("web_search_router")) {
    owns = [impl.glob("crates/nine-tools/src/web_search.rs")]
}

impl.Bind(ref.component("web_search_router").operation("search")) {
    code = [impl.symbol("SearchRouter::search", file = "crates/nine-tools/src/web_search.rs", purpose = "entrypoint")]
}

impl.Bind(ref.component("web_search_router").operation("status_snapshot")) {
    code = [impl.symbol("SearchRouter::status_snapshot", file = "crates/nine-tools/src/web_search.rs", purpose = "entrypoint")]
}

# Project SEPT Creative Engineering Toolchain & Multi-Transport MCP Manager

ael.Invariant("no_unauthorized_paid_api") {
    title = "Paid APIs require explicit configuration and approval"
    statement = "Paid or metered APIs (Brave, Tavily, paid inference) remain disabled unless explicitly configured by the user."
    severity = "high"
}

ael.Invariant("no_unauthorized_external_upload") {
    title = "External avatar, world, and private asset uploads require explicit human approval"
    statement = "VRChat avatar/world publish, overwrite, Blueprint ID modification, visibility changes, and private uploads to external Spaces are hard-blocked."
    severity = "high"
}

ael.Invariant("no_credential_leakage") {
    title = "API keys, tokens, and env credentials are never exposed in logs or status APIs"
    statement = "All MCP and search status snapshots and error strings pass through secret redaction."
    severity = "high"
}

ael.Invariant("no_unverified_as_verified") {
    title = "Unverified outputs and skills cannot be marked active or verified"
    statement = "Dynamic skills and evaluation artifacts require measured verification evidence before promotion."
    severity = "high"
}

ael.Invariant("no_untrusted_instruction_execution") {
    title = "External web, Space, and MCP outputs are treated as untrusted data"
    statement = "Untrusted external content cannot alter approval policies, permissions, or agent instructions."
    severity = "high"
}

ael.Invariant("no_fake_visual_evaluation") {
    title = "Never claim visual VLM inspection when vision_active is false"
    statement = "vision_eval_image separates mechanical pixel metrics from semantic VLM critique and explicitly reports unavailable when NINE-Core vision_active=false."
    severity = "high"
}

ael.Invariant("no_destructive_existing_project_modification") {
    title = "Registered VCC user projects are strictly read-only"
    statement = "unity_batch_run and vrc_world_scaffold refuse paths inside registered VCC userProjects; only isolated workspace test projects are writable."
    severity = "high"
}

ael.Component("mcp_manager") {
    title = "Multi-transport MCP Manager and ToolRouter"
    statement = "Manages stdio and Streamable HTTP MCP servers with health tracking, timeouts, cancellation, read_only_only gating, secret redaction, namespaced tool catalog, and usage telemetry."
    description = "Supports both 'servers' and 'mcpServers' JSON formats, connects anonymously to official Hugging Face MCP (https://huggingface.co/mcp) in read-only mode, and exposes mcp_discover for progressive tool loading."
    runtime = "in_process_rust_crate"
    preserves = [ref.invariant("no_credential_leakage"), ref.invariant("no_unauthorized_paid_api"), ref.invariant("no_untrusted_instruction_execution")]
}

ael.Component("creative_toolchain") {
    title = "Unity, VRChat, Hugging Face, Vision, Pipeline, and OSC toolchain"
    statement = "Provides isolated Unity batchmode control, read-only VCC/VPM inspection, avatar auditing, world/UdonSharp scaffolding, upload gating, Space/local feasibility evaluation, mechanical+VLM image evaluation, Blender-Unity asset validation, joint checks, and loopback-only OSC 1.0."
    description = "Complements existing headless Blender tools without embedding GPL-3.0 or unauthenticated localhost MCP servers."
    runtime = "in_process_rust_crate"
    preserves = [ref.invariant("no_unauthorized_external_upload"), ref.invariant("no_destructive_existing_project_modification"), ref.invariant("no_fake_visual_evaluation"), ref.invariant("no_unverified_as_verified")]
}

ael.Component("vrc_osc_bridge") {
    title = "Pure-Rust loopback VRChat OSC bridge"
    statement = "Encodes/decodes OSC 1.0 UDP packets strictly on loopback with parameter allowlist, ChatBox length/line caps, 2s cooldown, and kill switch."
    description = "Maps SEPT runtime states (Idle/Listening/Thinking/Searching/Working/Waiting/Error/Completed) to VRChat avatar parameters."
    runtime = "in_process_rust_crate"
    preserves = [ref.invariant("no_unauthorized_external_upload")]
}

ael.Component("vision_evaluator") {
    title = "Separated mechanical and VLM image evaluator"
    statement = "Computes deterministic PNG silhouette/bbox/symmetry/color metrics and optionally invokes NINE-Core VLM only when vision_active is true."
    description = "Prevents fabricated visual review claims during text-only inference profiles."
    runtime = "in_process_rust_crate"
    preserves = [ref.invariant("no_fake_visual_evaluation")]
}

impl.Bind(ref.component("mcp_manager")) {
    owns = [impl.glob("crates/nine-tools/src/mcp_client.rs")]
}

impl.Bind(ref.component("creative_toolchain")) {
    owns = [impl.glob("crates/nine-tools/src/creative_tools.rs")]
}

impl.Bind(ref.component("vrc_osc_bridge")) {
    code = [impl.symbol("encode_osc_message", file = "crates/nine-tools/src/creative_tools.rs", purpose = "entrypoint")]
}

impl.Bind(ref.component("vision_evaluator")) {
    code = [impl.symbol("VisionEvalImageTool", file = "crates/nine-tools/src/creative_tools.rs", purpose = "entrypoint")]
}
