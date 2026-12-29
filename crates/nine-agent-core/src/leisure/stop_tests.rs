//! Deliberately separate delivery of cancellation from acknowledgement.
use super::{
    storage::StateFile, Activity, ActivityKind, ActivityState, EndReason, Host, LeisureRequest,
    LeisureState, StopStatus,
};
use crate::{hive::InferencePriority, AgentConfig, AgentRuntime};
use anyhow::Result;
use async_trait::async_trait;
use nine_core_client::{
    BackendError, ChunkCallback, CompletionResult, InferenceBackend, MockInferenceBackend,
    MockTurnStep,
};
use nine_protocol::{BackendCapabilities, ChatMessage, NineCoreTelemetry, ToolDefinition};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::{sync::Notify, time::timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const LIMIT: Duration = Duration::from_secs(6);

#[derive(Default)]
struct GatedMock {
    inner: MockInferenceBackend,
    started: Notify,
    saw_cancel: Notify,
    acknowledge: Notify,
    disconnect: bool,
}

#[async_trait]
impl InferenceBackend for GatedMock {
    fn backend_name(&self) -> &str {
        self.inner.backend_name()
    }
    async fn capabilities(&self) -> BackendCapabilities {
        self.inner.capabilities().await
    }
    async fn fetch_telemetry(&self) -> NineCoreTelemetry {
        self.inner.fetch_telemetry().await
    }
    async fn switch_profile(&self, _: &str, _: Option<u32>) -> Result<serde_json::Value> {
        panic!("leisure must not switch profiles")
    }
    async fn available_profiles(&self) -> Result<Vec<String>> {
        self.inner.available_profiles().await
    }
    async fn chat_stream_boxed(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolDefinition],
        cancel: CancellationToken,
        on_chunk: ChunkCallback,
    ) -> Result<CompletionResult, BackendError> {
        assert!(tools.is_empty());
        self.inner.push_step(MockTurnStep {
            delay_per_chunk_ms: 60_000,
            ..MockTurnStep::text("must not finish")
        });
        self.started.notify_one();
        let result = self
            .inner
            .chat_stream_boxed(messages, tools, cancel, on_chunk)
            .await;
        assert!(matches!(result, Err(BackendError::Cancelled)));
        self.saw_cancel.notify_one();
        if self.disconnect {
            return Err(BackendError::Stream("lost connection".into()));
        }
        // Simulate a transport still draining, potentially forever.
        self.acknowledge.notified().await;
        result
    }
}

fn runtime(dir: &Path, mock: &Arc<GatedMock>) -> Result<Arc<AgentRuntime>> {
    let mut rt =
        AgentRuntime::with_backend(AgentConfig::for_workspace(dir.to_owned()), mock.clone())?;
    Arc::get_mut(&mut rt).unwrap().leisure_host = Some(Host::default());
    Ok(rt)
}

fn seed(dir: &Path) -> Result<LeisureRequest> {
    let mut state = LeisureState {
        enabled: true,
        ..Default::default()
    };
    state.register(Activity::new(
        "a",
        "Sketch",
        ActivityKind::Creative,
        1,
        "now",
    ))?;
    StateFile::lock(&LeisureState::default_path(dir))?.save(&state)?;
    Ok(LeisureRequest {
        activity_id: "a".into(),
        system_prompt: "Sketch only".into(),
        user_prompt: "Draw a fox".into(),
        resume: false,
        timeout: Duration::from_secs(30),
        max_steps: 1,
    })
}

#[tokio::test]
async fn preemption_holds_permit_and_file_until_same_backend_call_acknowledges() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("leisure-ack-{}", Uuid::new_v4()));
    let mock = Arc::new(GatedMock::default());
    let rt = runtime(&dir, &mock)?;
    let req = seed(&dir)?;
    let run = tokio::spawn({
        let rt = rt.clone();
        async move { rt.run_leisure(req, CancellationToken::new()).await }
    });
    timeout(LIMIT, mock.started.notified()).await?;
    {
        let scheduler = rt.hive.scheduler();
        let work = CancellationToken::new();
        let mut slot = Box::pin(scheduler.acquire("work", InferencePriority::Worker, &work));
        tokio::select! {
            _ = &mut slot => panic!("work admitted before cancellation acknowledgement"),
            seen = timeout(LIMIT, mock.saw_cancel.notified()) => seen?,
        }
        assert!(!run.is_finished());
        assert_eq!(scheduler.stats().queue_depth, 1);
        assert!(scheduler.stats().active_holder.is_some());
        assert!(StateFile::lock(&LeisureState::default_path(&dir)).is_err());
        mock.acknowledge.notify_one();
        let _permit = timeout(LIMIT, slot).await?.unwrap();
        let report = timeout(LIMIT, run).await???;
        assert_eq!(report.stop, StopStatus::CancellationAcknowledged);
        assert_eq!(report.end_reason, EndReason::Interrupted);
        assert_eq!(mock.inner.recorded_calls().len(), 1);
        assert!(!work.is_cancelled());
    }
    drop(rt);
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[tokio::test]
async fn missing_ack_is_bounded_and_fences_retry_across_runtime_restart() -> Result<()> {
    check_missing_ack(false).await
}

#[tokio::test]
async fn transport_error_during_grace_is_not_an_ack() -> Result<()> {
    check_missing_ack(true).await
}

async fn check_missing_ack(disconnect: bool) -> Result<()> {
    let dir = std::env::temp_dir().join(format!("leisure-fence-{}", Uuid::new_v4()));
    let mock = Arc::new(GatedMock {
        disconnect,
        ..Default::default()
    });
    let rt = runtime(&dir, &mock)?;
    let mut req = seed(&dir)?;
    let interrupt = CancellationToken::new();
    let run = tokio::spawn({
        let rt = rt.clone();
        let req = req.clone();
        let interrupt = interrupt.clone();
        async move { rt.run_leisure(req, interrupt).await }
    });
    timeout(LIMIT, mock.started.notified()).await?;
    interrupt.cancel();
    timeout(LIMIT, mock.saw_cancel.notified()).await?;
    // Never signal acknowledge. The caller should outlive the stop grace only briefly.
    let report = timeout(LIMIT, run).await???;
    assert_eq!(report.stop, StopStatus::Unconfirmed);
    assert_eq!(report.end_reason, EndReason::Interrupted);
    assert!(report.conservative_charge);
    assert_eq!(report.usage.steps, 1);
    assert!(report.usage.tokens > 0);
    assert!(rt.hive.scheduler().stats().active_holder.is_none());
    drop(rt);

    let path = LeisureState::default_path(&dir);
    let saved = StateFile::lock(&path)?.read()?;
    assert!(saved.stop_unconfirmed);
    assert_eq!(saved.activities[0].state, ActivityState::Paused);
    assert_eq!(saved.observations.len(), 1);
    assert_eq!(saved.observations[0].stop, StopStatus::Unconfirmed);
    assert_eq!(saved.observations[0].usage, report.usage);
    let rt = runtime(&dir, &mock)?;
    req.resume = true;
    let error = timeout(LIMIT, rt.run_leisure(req, CancellationToken::new()))
        .await?
        .unwrap_err();
    assert!(error.to_string().contains("unconfirmed"));
    assert_eq!(mock.inner.recorded_calls().len(), 1);
    assert_eq!(StateFile::lock(&path)?.read()?.observations.len(), 1);
    drop(rt);
    std::fs::remove_dir_all(dir)?;
    Ok(())
}
