import ael
import ael.impl
import ael.ref as ref

# nine-core-client: inference backends.
# Depends on nine-protocol.

ael.Component("nine_core_client") {
    title = "Inference backends"
    statement = "Streams chat completions from NINE-Core or OpenAI-compatible backends."
    description = "Owns cancellation-aware SSE streaming, model-preserving profile switches, and the opt-in InferencePolicy. Mock backend supports offline tests."
    runtime = "in_process_rust_crate"
}

ael.Operation(ref.component("nine_core_client"), "chat_stream_cancellable") {
    title = "Stream a chat completion with cancellation"
    statement = "Streams tokens from the configured backend until completion or cancellation."
    description = "chat_stream_cancellable yields deltas through a callback and aborts promptly on cancellation."
    pre = ["client is configured with a reachable backend"]
    post = ["Stream completes or is cancelled without hanging"]
    errors = {}
}

impl.Bind(ref.component("nine_core_client")) {
    owns = [impl.glob("crates/nine-core-client/src/**")]
}

impl.Bind(ref.component("nine_core_client").operation("chat_stream_cancellable")) {
    code = [impl.symbol("LlmClient::chat_stream_cancellable", file = "crates/nine-core-client/src/lib.rs", purpose = "entrypoint")]
}
