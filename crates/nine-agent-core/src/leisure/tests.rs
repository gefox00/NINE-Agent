use super::{storage::StateFile, *};
use crate::{hive::InferencePriority, AgentConfig, AgentRuntime};
use nine_core_client::{MockInferenceBackend, MockTurnStep};
use nine_protocol::{ApprovalMode, Role, TurnRequest, TurnState};
use std::{fs, sync::Arc};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

fn seed() -> LeisureState {
    let mut s = LeisureState {
        enabled: true,
        ..Default::default()
    };
    s.register(Activity::new(
        "a",
        "短編を書く",
        ActivityKind::Creative,
        1,
        "t",
    ))
    .unwrap();
    s
}

fn request() -> LeisureRequest {
    LeisureRequest {
        activity_id: "a".into(),
        system_prompt: "Private host instruction".into(),
        user_prompt: "Write one short scene.".into(),
        resume: false,
        timeout: Duration::from_secs(10),
        max_steps: 3,
    }
}

fn slow() -> MockTurnStep {
    MockTurnStep {
        delay_per_chunk_ms: 30_000,
        ..MockTurnStep::text("too late")
    }
}
fn prefix() -> MockTurnStep {
    MockTurnStep {
        finish_reason: Some("length".into()),
        reasoning: "PRIVATE REASONING".into(),
        ..MockTurnStep::text("窓辺の狐は")
    }
}

struct Lab {
    rt: Arc<AgentRuntime>,
    mock: MockInferenceBackend,
    path: PathBuf,
    // Drop SQLite and backend handles first (Windows).
    _dir: TestDir,
}

struct TestDir(PathBuf);

impl Drop for TestDir {
    fn drop(&mut self) {
        // Never panic in Drop: a still-running supervisor task may hold the
        // SQLite file open on Windows, and panicking during unwind aborts the
        // whole test binary, hiding the real failure. Retry briefly, then
        // leave the directory for the OS temp cleaner and say so.
        for _ in 0..20 {
            match fs::remove_dir_all(&self.0) {
                Ok(()) => return,
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
        eprintln!("WARN leaked test workspace: {}", self.0.display());
    }
}

impl Lab {
    fn new(steps: Vec<MockTurnStep>) -> Self {
        eprintln!("TRACE Lab::new start");
        let root = std::env::temp_dir().join(format!("sept-leisure-{}", uuid::Uuid::new_v4()));
        let path = LeisureState::default_path(&root);
        let mock = MockInferenceBackend::new(steps);
        let mut rt = Self::runtime(&root, &mock);
        Arc::get_mut(&mut rt).unwrap().leisure_host = Some(Host::default());
        StateFile::lock(&path).unwrap().save(&seed()).unwrap();
        eprintln!("TRACE Lab::new done");
        Self {
            rt,
            mock,
            path,
            _dir: TestDir(root),
        }
    }
    fn runtime(root: &Path, mock: &MockInferenceBackend) -> Arc<AgentRuntime> {
        let mut cfg = AgentConfig::for_workspace(root.to_owned());
        cfg.approval_mode = ApprovalMode::FullAuto;
        AgentRuntime::with_backend(cfg, Arc::new(mock.clone())).unwrap()
    }
    fn snapshot(&self) -> LeisureState {
        serde_json::from_slice(&fs::read(&self.path).unwrap()).unwrap()
    }
    fn save(&self, state: &LeisureState) {
        StateFile::lock(&self.path).unwrap().save(state).unwrap();
    }
    async fn run(&self, req: LeisureRequest) -> RunReport {
        self.rt
            .run_leisure(req, CancellationToken::new())
            .await
            .unwrap()
    }
    fn start(&self, cancel: CancellationToken) -> tokio::task::JoinHandle<Result<RunReport>> {
        let rt = self.rt.clone();
        tokio::spawn(async move { rt.run_leisure(request(), cancel).await })
    }
    async fn called(&self, n: usize) {
        eprintln!("TRACE called({n}) waiting");
        wait_for(|| self.mock.recorded_call_count() >= n).await;
        eprintln!("TRACE called({n}) ok")
    }
}

async fn wait_for(mut condition: impl FnMut() -> bool) {
    // Poll with a sleep, never yield_now: a busy loop re-cloning recorded
    // calls churned gigabytes of allocation when the condition was slow.
    timeout(Duration::from_secs(4), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("condition not reached")
}

#[test]
fn queue_priority_pause_resume_withdraw_and_work_preemption() {
    let mut s = LeisureState::default();
    assert!(!s.enabled);
    assert!(s
        .register(Activity::new("a", "x", ActivityKind::Game, 1, "t"))
        .is_err());
    let mut s = seed();
    s.register(Activity::new("b", "x", ActivityKind::Game, 8, "t"))
        .unwrap();
    assert_eq!(s.select_next().as_deref(), Some("b"));
    assert_eq!(s.select_next(), None);
    s.pause("b").unwrap();
    s.resume("b").unwrap();
    s.preempt_for_work(ActivityMode::Work);
    assert_eq!(s.activities[1].state, ActivityState::Paused);
    assert!(s.resume("b").is_err());
    assert_eq!(s.select_next(), None);
    s.withdraw("b").unwrap();
    assert_eq!(s.activities[1].state, ActivityState::Withdrawn);
    s.disable();
    assert!(!s.enabled);
}

#[test]
fn proposal_bridge_and_mgba_stub() {
    assert_eq!(
        LeisureState::default()
            .propose_improvement("L-1", "gap", "missing tool")
            .status,
        "proposed"
    );
    assert!(MgbaUnavailable.start().is_err());
}

#[tokio::test]
async fn json_cannot_grant_host_access_or_enlarge_budget() {
    let lab = Lab::new(vec![]);
    let prod = Lab::runtime(&lab.rt.config.workspace, &lab.mock);
    let before = fs::read(&lab.path).unwrap();
    assert!(prod
        .run_leisure(request(), CancellationToken::new())
        .await
        .unwrap_err()
        .to_string()
        .contains("disabled by host"));
    assert_eq!(fs::read(&lab.path).unwrap(), before);
    drop(prod);
    let mut state = seed();
    state.budget.base_steps += 1;
    lab.save(&state);
    assert!(lab
        .rt
        .run_leisure(request(), CancellationToken::new())
        .await
        .is_err());
    let mut value = serde_json::to_value(seed()).unwrap();
    value["budget"]["bonus_steps"] = serde_json::json!(u32::MAX);
    value["budget"]["used_steps"] = serde_json::json!(20);
    fs::write(&lab.path, value.to_string()).unwrap();
    let r = lab.run(request()).await;
    assert_eq!(r.end_reason, EndReason::BudgetExhausted);
    assert_eq!(r.usage.steps, 0);
    assert!(lab.mock.recorded_calls().is_empty());
}

#[tokio::test]
async fn wrong_activity_or_corrupt_snapshot_never_dispatches_or_resets() {
    let lab = Lab::new(vec![]);
    for state in [
        ActivityState::Paused,
        ActivityState::Completed,
        ActivityState::Withdrawn,
    ] {
        let mut s = seed();
        s.activities[0].state = state;
        lab.save(&s);
        assert!(lab
            .rt
            .run_leisure(request(), CancellationToken::new())
            .await
            .is_err());
        assert_eq!(lab.snapshot().activities[0].state, state);
    }
    let mut s = seed();
    s.enabled = false;
    lab.save(&s);
    assert!(lab
        .rt
        .run_leisure(request(), CancellationToken::new())
        .await
        .is_err());
    let mut s = seed();
    s.activities.push(s.activities[0].clone());
    lab.save(&s);
    assert!(lab
        .rt
        .run_leisure(request(), CancellationToken::new())
        .await
        .is_err());
    fs::write(&lab.path, "bad json").unwrap();
    assert!(lab
        .rt
        .run_leisure(request(), CancellationToken::new())
        .await
        .is_err());
    assert_eq!(fs::read_to_string(&lab.path).unwrap(), "bad json");
    fs::remove_file(&lab.path).unwrap();
    assert!(lab
        .rt
        .run_leisure(request(), CancellationToken::new())
        .await
        .is_err());
    assert!(!lab.path.exists());
    assert!(lab.mock.recorded_calls().is_empty());
}

#[tokio::test]
async fn isolated_activity_interrupt_records_and_explicit_resume() {
    let lab = Lab::new(vec![prefix(), slow(), MockTurnStep::text("雪を見ていた。")]);
    let cancel = CancellationToken::new();
    let task = lab.start(cancel.clone());
    lab.called(2).await;
    let active = lab.snapshot();
    assert_eq!(active.activities[0].state, ActivityState::Active);
    assert_eq!(active.budget.used_steps, 2);
    assert!(active.pending.is_some());
    assert_eq!(active.activities[0].context.output, "窓辺の狐は");
    assert!(StateFile::lock(&lab.path).is_err());
    assert!(lab
        .rt
        .run_leisure(request(), CancellationToken::new())
        .await
        .is_err());
    assert_eq!(lab.mock.recorded_calls().len(), 2);
    cancel.cancel();
    let report = timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(report.end_reason, EndReason::Interrupted);
    assert_eq!(report.stop, StopStatus::CancellationAcknowledged);
    assert_eq!(report.usage.steps, 2);
    assert!(report.usage.elapsed_secs >= 2 && report.usage.tokens > 0);
    assert!(report.conservative_charge);
    let paused = lab.snapshot();
    assert!(paused.pending.is_none());
    assert_eq!(paused.mode, ActivityMode::Idle);
    assert_eq!(paused.activities[0].state, ActivityState::Paused);
    assert_eq!(paused.budget.used_steps, 2);
    assert_eq!(paused.observations.len(), 1);
    assert_eq!(paused.observations[0].usage, report.usage);
    assert_eq!(paused.observations[0].stop, report.stop);
    assert_eq!(paused.history, ["interrupted:a"]);
    assert!(lab.rt.hive.scheduler().stats().active_holder.is_none());
    assert!(!lab.rt.leisure_unsaved());
    let disk = fs::read_to_string(&lab.path).unwrap();
    assert!(!disk.contains("PRIVATE REASONING") && !disk.contains("Private host instruction"));
    assert!(lab
        .rt
        .messages_for(&lab.rt.session_id().await)
        .await
        .is_empty());
    println!(
        "LEISURE_EVIDENCE {}",
        serde_json::json!({"before_cancel":active,"after_cancel":paused,"scheduler":lab.rt.hive.scheduler().stats()})
    );

    let mut req = request();
    req.resume = true;
    let done = lab.run(req).await;
    assert_eq!(done.end_reason, EndReason::Completed);
    let after = lab.snapshot();
    assert_eq!(
        after.activities[0].context.output,
        "窓辺の狐は雪を見ていた。"
    );
    assert_eq!(after.activities[0].state, ActivityState::Completed);
    assert_eq!(after.budget.used_steps, 3);
    assert!(after.observations[1].resumed);
    println!("LEISURE_RESUMED {}", serde_json::to_string(&after).unwrap());
    let calls = lab.mock.recorded_calls();
    assert!(calls.iter().all(|c| c.tool_names.is_empty()));
    for c in &calls[1..] {
        assert!(c
            .messages
            .iter()
            .any(|m| m.role == Role::Assistant && m.content.as_deref() == Some("窓辺の狐は")));
        assert!(c.messages.iter().all(|m| m.reasoning_content.is_none()));
    }
}

#[tokio::test]
async fn completion_requires_final_content_and_not_merely_a_step_limit() {
    for (step, reason) in [
        (MockTurnStep::text("ok"), EndReason::Completed),
        (prefix(), EndReason::StepLimit),
        (
            MockTurnStep::reasoning_only("private"),
            EndReason::Incomplete,
        ),
        (MockTurnStep::text("  "), EndReason::Incomplete),
        (
            MockTurnStep::tool_call("a", "write_file", "{}"),
            EndReason::ToolDenied,
        ),
        (
            MockTurnStep::text("<tool_call>invalid"),
            EndReason::ToolDenied,
        ),
        (
            MockTurnStep {
                timings_present: Some(false),
                ..MockTurnStep::text("ok")
            },
            EndReason::Unmeasurable,
        ),
        (
            MockTurnStep {
                fail_with: Some("nope".into()),
                ..Default::default()
            },
            EndReason::BackendError,
        ),
        (
            MockTurnStep {
                incomplete_stream_error: Some("EOF".into()),
                ..MockTurnStep::text("part")
            },
            EndReason::BackendError,
        ),
    ] {
        let lab = Lab::new(vec![step]);
        let r = lab
            .run(LeisureRequest {
                max_steps: 1,
                ..request()
            })
            .await;
        assert_eq!(r.end_reason, reason);
        assert!(r.usage.tokens > 0 && r.usage.elapsed_secs >= 1);
        assert_eq!(r.usage.steps, 1);
        assert_eq!(r.usage.tool_calls, 0);
        assert_eq!(
            r.conservative_charge,
            matches!(reason, EndReason::BackendError | EndReason::Unmeasurable)
        );
        let s = lab.snapshot();
        assert_eq!(s.mode, ActivityMode::Idle);
        assert_eq!(
            s.activities[0].state == ActivityState::Completed,
            reason == EndReason::Completed
        );
        assert!(lab.mock.recorded_calls()[0].tool_names.is_empty());
        assert!(lab.rt.hive.scheduler().stats().active_holder.is_none());
    }
}

#[tokio::test]
async fn preflight_cancellation_timeout_limits_and_insufficient_credit_are_free() {
    for reason in [
        EndReason::TimedOut,
        EndReason::Interrupted,
        EndReason::StepLimit,
        EndReason::BudgetExhausted,
    ] {
        let lab = Lab::new(vec![]);
        let mut req = request();
        let cancel = CancellationToken::new();
        match reason {
            EndReason::TimedOut => req.timeout = Duration::ZERO,
            EndReason::Interrupted => cancel.cancel(),
            EndReason::StepLimit => req.max_steps = 0,
            _ => {
                let mut s = seed();
                s.budget.base_tokens = 1;
                lab.save(&s);
            }
        }
        let r = lab.rt.run_leisure(req, cancel).await.unwrap();
        assert_eq!(r.end_reason, reason);
        assert_eq!(r.usage, MeasuredUsage::default());
        assert_eq!(r.stop, StopStatus::NotStarted);
        assert!(lab.mock.recorded_calls().is_empty());
    }
}

#[tokio::test]
async fn budget_boundary_and_timeout_stop_a_running_request() {
    for reason in [EndReason::TimedOut, EndReason::BudgetExhausted] {
        let lab = Lab::new(vec![slow()]);
        let mut req = request();
        if reason == EndReason::BudgetExhausted {
            let mut s = seed();
            s.budget.base_time_secs = 1;
            lab.save(&s);
        } else {
            req.timeout = Duration::from_millis(350);
        }
        let r = lab.run(req).await;
        assert_eq!(r.end_reason, reason);
        assert_eq!(r.stop, StopStatus::CancellationAcknowledged);
        assert_eq!(r.usage.steps, 1);
        assert!(r.conservative_charge);
        assert_eq!(lab.snapshot().activities[0].state, ActivityState::Paused);
    }
    let lab = Lab::new(vec![prefix()]);
    let mut s = seed();
    s.budget.base_steps = 1;
    lab.save(&s);
    assert_eq!(
        lab.run(request()).await.end_reason,
        EndReason::BudgetExhausted
    );
    assert_eq!(lab.mock.recorded_calls().len(), 1);
}

#[tokio::test]
async fn scheduler_queue_abort_never_dispatches_or_leaks_a_ticket() {
    let lab = Lab::new(vec![]);
    let sched = lab.rt.hive.scheduler();
    let permit = sched
        .acquire(
            "worker",
            InferencePriority::Worker,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    let task = lab.start(cancel.clone());
    wait_for(|| sched.stats().queue_depth == 1).await;
    cancel.cancel();
    let r = task.await.unwrap().unwrap();
    assert_eq!(r.end_reason, EndReason::Interrupted);
    assert_eq!(r.stop, StopStatus::NotStarted);
    assert_eq!(r.usage.steps, 0);
    assert_eq!(sched.stats().queue_depth, 0);
    assert!(lab.mock.recorded_calls().is_empty());
    drop(permit);
}

#[tokio::test]
async fn caller_task_abort_still_settles_and_releases_host() {
    let lab = Lab::new(vec![slow(), MockTurnStep::text("resumed")]);
    let task = lab.start(CancellationToken::new());
    lab.called(1).await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    wait_for(|| StateFile::lock(&lab.path).is_ok()).await;
    assert_eq!(
        lab.snapshot().observations[0].stop,
        StopStatus::CancellationAcknowledged
    );
    assert!(lab.rt.hive.scheduler().stats().active_holder.is_none());
    let r = lab
        .run(LeisureRequest {
            resume: true,
            ..request()
        })
        .await;
    assert_eq!(r.end_reason, EndReason::Completed);
}

#[tokio::test]
async fn work_hive_and_emergency_stop_preempt_leisure() {
    for source in ["hive", "emergency", "user", "slash"] {
        let lab = Lab::new(vec![slow(), MockTurnStep::text("work done")]);
        let task = lab.start(CancellationToken::new());
        lab.called(1).await;
        eprintln!("TRACE source={source} called");
        match source {
            "hive" => {
                let _permit = lab
                    .rt
                    .hive
                    .scheduler()
                    .acquire(
                        "worker",
                        InferencePriority::Worker,
                        &CancellationToken::new(),
                    )
                    .await
                    .unwrap();
            }
            "slash" => {
                lab.rt.try_handle_slash_command("/compact").await.unwrap();
            }
            "emergency" => {
                lab.rt.cancel_all_turns().await;
            }
            _ => {
                let sid = lab.rt.session_id().await;
                let work = lab
                    .rt
                    .run_turn_request(TurnRequest::new(sid, "hi"))
                    .await
                    .unwrap();
                assert_eq!(work.state, TurnState::Completed);
                assert_eq!(work.final_text, "work done");
            }
        }
        eprintln!("TRACE source={source} preempt done, awaiting task");
        let r = task.await.unwrap().unwrap();
        eprintln!("TRACE source={source} task done: {r:?}");
        assert_eq!(r.end_reason, EndReason::Interrupted);
        assert_eq!(r.stop, StopStatus::CancellationAcknowledged);
    }
}

#[tokio::test]
async fn crash_recovery_is_idempotent_preserves_debit_and_never_replays() {
    for pending in [false, true] {
        let lab = Lab::new(vec![]);
        let mut s = seed();
        s.select_next();
        if pending {
            let debit = MeasuredUsage {
                steps: 1,
                tokens: 1024,
                elapsed_secs: 5,
                ..Default::default()
            };
            s.budget.charge(debit);
            s.pending = Some(debit);
        }
        lab.save(&s);
        for _ in 0..2 {
            assert!(lab
                .rt
                .run_leisure(request(), CancellationToken::new())
                .await
                .is_err());
        }
        let recovered = lab.snapshot();
        assert_eq!(recovered.observations.len(), 1);
        assert_eq!(recovered.history, ["recovered:a"]);
        assert_eq!(recovered.budget.remaining(), s.budget.remaining());
        assert_eq!(recovered.activities[0].state, ActivityState::Paused);
        assert_eq!(recovered.stop_unconfirmed, pending);
        assert!(lab.mock.recorded_calls().is_empty());
    }
}

#[tokio::test]
async fn process_loss_retains_prior_output_and_inflight_debit() -> Result<()> {
    const PROBE: &str = "NINE_LEISURE_TEST_CRASH_PROCESS";
    if std::env::var_os(PROBE).is_some() {
        // Only the subprocess runs here. Exit during a live second inference,
        // bypassing Rust destructors, Tokio cleanup and final reconciliation.
        let root = std::env::current_dir()?;
        assert!(root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("sept-crash-"));
        let mock = MockInferenceBackend::new(vec![prefix(), slow()]);
        let mut rt = Lab::runtime(&root, &mock);
        Arc::get_mut(&mut rt).unwrap().leisure_host = Some(Host::default());
        StateFile::lock(&LeisureState::default_path(&root))?.save(&seed())?;
        tokio::spawn(async move { rt.run_leisure(request(), CancellationToken::new()).await });
        wait_for(|| mock.recorded_call_count() == 2).await;
        std::process::exit(86);
    }
    let dir = TestDir(std::env::temp_dir().join(format!("sept-crash-{}", uuid::Uuid::new_v4())));
    fs::create_dir(&dir.0)?;
    let module = module_path!().split_once("::").unwrap().1;
    let out = std::process::Command::new(std::env::current_exe()?)
        .arg("--exact")
        .arg(format!(
            "{module}::process_loss_retains_prior_output_and_inflight_debit"
        ))
        .current_dir(&dir.0)
        .env(PROBE, "1")
        .output()?;
    assert_eq!(out.status.code(), Some(86), "{out:?}");
    let path = LeisureState::default_path(&dir.0);
    let active = StateFile::lock(&path)?.read()?;
    assert_eq!(active.activities[0].state, ActivityState::Active);
    assert_eq!(active.budget.used_steps, 2);
    assert!(active.pending.is_some());
    let mock = MockInferenceBackend::default();
    let mut rt = Lab::runtime(&dir.0, &mock);
    Arc::get_mut(&mut rt).unwrap().leisure_host = Some(Host::default());
    let err = rt
        .run_leisure(request(), CancellationToken::new())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("recovered"));
    let recovered = StateFile::lock(&path)?.read()?;
    assert_eq!(recovered.budget.remaining(), active.budget.remaining());
    assert_eq!(recovered.activities[0].state, ActivityState::Paused);
    assert_eq!(recovered.activities[0].context.output, "窓辺の狐は");
    assert_eq!(recovered.observations[0].usage.steps, 2);
    assert_eq!(recovered.observations[0].usage, active.budget.usage());
    assert!(recovered.run_start.is_none());
    assert!(recovered.stop_unconfirmed);
    assert!(mock.recorded_calls().is_empty());
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn settlement_io_error_is_visible_and_leaves_durable_reservation() {
    use std::os::windows::fs::OpenOptionsExt;
    let lab = Lab::new(vec![slow()]);
    let mut events = lab.rt.subscribe();
    let cancel = CancellationToken::new();
    let task = lab.start(cancel.clone());
    lab.called(1).await;
    let in_flight = lab.snapshot();
    // Omit FILE_SHARE_DELETE to simulate a reader blocking atomic replacement.
    let no_replace = fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(&lab.path)
        .unwrap();
    cancel.cancel();
    let err = task.await.unwrap().unwrap_err();
    assert!(err.to_string().contains("save leisure state"));
    assert!(lab.rt.leisure_unsaved());
    assert!(
        matches!(events.try_recv().unwrap().event, nine_protocol::AgentEvent::PersistenceFailed{operation,..} if operation=="leisure_checkpoint")
    );
    drop(no_replace);
    let on_disk = lab.snapshot();
    assert_eq!(on_disk.pending, in_flight.pending);
    assert!(on_disk.pending.is_some());
    assert_eq!(on_disk.budget.remaining(), in_flight.budget.remaining());
    assert!(lab
        .rt
        .run_leisure(request(), CancellationToken::new())
        .await
        .is_err());
    assert!(lab.snapshot().stop_unconfirmed);
    assert_eq!(lab.mock.recorded_calls().len(), 1);
}

#[test]
fn context_is_utf8_bounded_and_invalid_timings_fail_closed() {
    let mut context = ActivityContext::default();
    context.append(&"狐".repeat(CONTEXT_BYTES));
    assert!(context.truncated && context.output.len() <= CONTEXT_BYTES);
    let mut timing = TurnTimings {
        timings_present: true,
        total_ms: f64::NAN,
        predicted_n: 1,
        prompt_n: 1,
        ..Default::default()
    };
    assert!(MeasuredUsage::from_timings(&timing, Duration::ZERO).is_none());
    timing.total_ms = 0.5;
    timing.predicted_n = u64::MAX;
    assert_eq!(
        MeasuredUsage::from_timings(&timing, Duration::ZERO)
            .unwrap()
            .tokens,
        u64::MAX
    );
}
