//! Exercise the real Core HTTP client against an isolated, unfinished SSE response.
use super::{
    storage::StateFile, Activity, ActivityKind, ActivityMode, ActivityState, EndReason, Host,
    LeisureRequest, LeisureState, StopStatus,
};
use crate::{AgentConfig, AgentRuntime};
use anyhow::{Context, Result};
use std::io::ErrorKind::{ConnectionAborted, ConnectionReset};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn interrupted_core_stream_disconnects_and_checkpoints_visible_prefix() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let dir = std::env::temp_dir().join(format!("leisure-http-{}", uuid::Uuid::new_v4()));
    let mut config = AgentConfig::for_workspace(dir.clone());
    config.client.nine_core_base = format!("http://{}", listener.local_addr()?);
    config.client.api_base = format!("{}/v1", config.client.nine_core_base);
    let mut rt = AgentRuntime::new(config)?;
    Arc::get_mut(&mut rt).unwrap().leisure_host = Some(Host::default());

    let path = LeisureState::default_path(&dir);
    let mut state = LeisureState {
        enabled: true,
        ..Default::default()
    };
    state.register(Activity::new(
        "story",
        "Draft",
        ActivityKind::Creative,
        1,
        "t",
    ))?;
    StateFile::lock(&path)?.save(&state)?;
    let req = LeisureRequest {
        activity_id: "story".into(),
        user_prompt: "Write a story".into(),
        system_prompt: "Creative writing".into(),
        resume: false,
        timeout: Duration::from_secs(30),
        max_steps: 1,
    };
    let interrupt = CancellationToken::new();
    let peer = async {
        let (socket, _) = listener.accept().await?;
        let mut reader = BufReader::new(socket);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut headers).await?, 0);
        }
        assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
        let len = headers
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
            .context("missing content length")?
            .1
            .trim()
            .parse::<usize>()?;
        let mut body = vec![0; len];
        reader.read_exact(&mut body).await?;
        let body: serde_json::Value = serde_json::from_slice(&body)?;
        assert!(body.get("tools").is_none() && body.get("tool_choice").is_none());
        assert_eq!(body["stream"], true);
        let active: LeisureState = serde_json::from_slice(&std::fs::read(&path)?)?;
        assert_eq!(active.activities[0].state, ActivityState::Active);
        assert_eq!(active.pending.unwrap().steps, 1);

        reader.get_mut().write_all(concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"private\",\"content\":\"Once\"}}]}\n\n",
        ).as_bytes()).await?;
        // Keep the socket open without [DONE]. The saved prefix below proves
        // that the real SSE callback ran before cancellation.
        tokio::time::sleep(Duration::from_millis(150)).await;
        interrupt.cancel();
        match reader.read(&mut [0]).await {
            Ok(0) => {}
            Err(e) if matches!(e.kind(), ConnectionReset | ConnectionAborted) => {}
            other => panic!("expected HTTP peer disconnect, got {other:?}"),
        }
        Ok::<_, anyhow::Error>(())
    };
    let (report, ()) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::try_join!(rt.run_leisure(req, interrupt.clone()), peer)
    })
    .await??;
    assert_eq!(report.end_reason, EndReason::Interrupted);
    assert_eq!(report.stop, StopStatus::CancellationAcknowledged);
    assert_eq!(report.usage.steps, 1);
    assert!(report.conservative_charge && report.usage.tokens > 0);
    assert!(rt.hive.scheduler().stats().active_holder.is_none());
    let saved = StateFile::lock(&path)?.read()?;
    assert!(saved.pending.is_none());
    assert_eq!(saved.mode, ActivityMode::Idle);
    assert_eq!(saved.activities[0].state, ActivityState::Paused);
    assert_eq!(saved.activities[0].context.output, "Once");
    assert!(!std::fs::read_to_string(&path)?.contains("private"));
    assert_eq!(saved.budget.used_tokens, report.usage.tokens);
    assert_eq!(saved.observations.len(), 1);
    assert_eq!(saved.observations[0].stop, report.stop);
    assert_eq!(saved.observations[0].usage, report.usage);
    drop(rt);
    std::fs::remove_dir_all(dir)?;
    Ok(())
}
