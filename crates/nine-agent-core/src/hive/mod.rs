//! PROJECT SEPT — HIVE: Collaborative Multi-Agent Architecture.
//!
//! - Stage 1: Core types, 13 roles, checked 12-state lifecycle, permission subsetting,
//!   `ResourceGovernor`, and single-flight priority `InferenceScheduler`.
//! - Stage 2: `TaskDag`, `SharedWorkspace` (content-addressed artifacts), and structured
//!   `HiveMessageBus` protocol.
//! - Stage 3: `HiveRuntime`, per-resource locks, isolated agent contexts, parallel read-only tool
//!   lanes, and locked-criteria review/revision loops.

pub mod dag;
pub mod governor;
pub mod protocol;
pub mod runtime;
pub mod scheduler;
pub mod types;
pub mod workspace;

pub use dag::{DagChangeEvent, TaskDag, TaskNode, TaskStatus};
pub use governor::{GovernorLimits, GovernorSnapshot, GovernorUsage, ResourceGovernor};
pub use protocol::{HiveMessage, HiveMessageBus, HiveMessageKind, MessageDraft};
pub use runtime::{
    parse_revision_verdict, plan_team_dag, root_team_permission_ceiling,
    tool_allowed_for_permissions, HiveResourceLocks, HiveRuntime, HiveStatusSnapshot,
    TeamRunOutcome, TeamRuntimeState, TeamSnapshot, TeamSpec, TeamSummary,
};
pub use scheduler::{InferencePermit, InferencePriority, InferenceScheduler, SchedulerStats};
pub use types::{
    recommend_hive_mode, AgentProfile, AgentResult, AgentRole, AgentSnapshot, AgentState,
    HiveExecutionMode, Permission, PermissionSet,
};
pub use workspace::{ArtifactRecord, ArtifactSpec, ArtifactVerification, SharedWorkspace};

#[cfg(test)]
mod stage1_tests {
    use super::*;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    #[test]
    fn test_state_machine_and_permission_subsetting() {
        assert!(AgentState::Created.can_transition_to(AgentState::Ready));
        assert!(AgentState::Running.can_transition_to(AgentState::WaitingForInference));
        assert!(AgentState::WaitingForInference.can_transition_to(AgentState::Running));
        assert!(!AgentState::Completed.can_transition_to(AgentState::Running));
        assert!(!AgentState::Cancelled.can_transition_to(AgentState::Ready));

        assert_eq!(recommend_hive_mode("こんにちは"), HiveExecutionMode::Single);
        assert_eq!(
            recommend_hive_mode("Ez-8をblenderで再制作してunityで検証"),
            HiveExecutionMode::Team
        );
        assert_eq!(
            recommend_hive_mode("このコードをレビューして"),
            HiveExecutionMode::Review
        );

        let parent = AgentRole::Orchestrator.default_permissions();
        let mut greedy = AgentRole::Developer.default_permissions();
        greedy.allowed.insert(Permission::VrcUpload);
        greedy.allowed.insert(Permission::PaidApi);
        let child = parent.derive_child(&greedy);
        assert!(!child.allowed.contains(&Permission::VrcUpload));
        assert!(!child.allowed.contains(&Permission::PaidApi));
        assert!(!child.allowed.contains(&Permission::RunTests)); // parent lacks RunTests
        assert!(parent.can_grant_child(&child));
    }

    #[test]
    fn test_governor_enforces_depth_agents_tokens_and_cost() {
        let gov = ResourceGovernor::new(GovernorLimits {
            max_concurrent_agents: 2,
            max_total_agents: 2,
            max_delegation_depth: 1,
            max_total_tokens: 100,
            max_cost_usd: 0.0,
            ..GovernorLimits::default()
        });
        assert!(gov.try_acquire_agent(2).is_err());
        assert!(gov.try_acquire_agent(1).is_ok());
        assert!(gov.try_acquire_agent(1).is_ok());
        assert!(gov.try_acquire_agent(1).is_err());
        gov.release_agent();
        assert!(gov.try_acquire_agent(1).is_err()); // total still capped at 2
        assert!(gov.record_tokens(80).is_ok());
        assert!(gov.record_tokens(30).is_err());
        assert!(gov.record_tool_call(true, 0.01).is_err());
    }

    #[tokio::test]
    async fn test_scheduler_priority_and_cancel() {
        let sched = InferenceScheduler::new();
        let c = CancellationToken::new();
        let hold = sched
            .acquire("holder", InferencePriority::Orchestrator, &c)
            .await
            .unwrap();

        let s1 = sched.clone();
        let c1 = c.clone();
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let o1 = order.clone();
        let low = tokio::spawn(async move {
            let _p = s1
                .acquire("worker_low", InferencePriority::Worker, &c1)
                .await
                .unwrap();
            o1.lock().unwrap().push("low");
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        let s2 = sched.clone();
        let c2 = c.clone();
        let o2 = order.clone();
        let high = tokio::spawn(async move {
            let _p = s2
                .acquire("user_high", InferencePriority::UserInteractive, &c2)
                .await
                .unwrap();
            o2.lock().unwrap().push("high");
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        let s3 = sched.clone();
        let cancel_me = CancellationToken::new();
        let cancel_me_bg = cancel_me.clone();
        let cancelled = tokio::spawn(async move {
            s3.acquire("cancelled", InferencePriority::Background, &cancel_me_bg)
                .await
                .is_err()
        });
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        cancel_me.cancel();
        assert!(cancelled.await.unwrap());

        drop(hold);
        high.await.unwrap();
        low.await.unwrap();
        assert_eq!(*order.lock().unwrap(), vec!["high", "low"]);
        let st = sched.stats();
        assert_eq!(st.total_granted, 3);
        assert_eq!(st.total_cancelled_waits, 1);
    }
}

#[cfg(test)]
mod stage2_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_dag_cycle_deadlock_locked_criteria_and_checkpoint() {
        let mut dag = TaskDag::new("team_test");
        let t1 = TaskNode::new(
            "t1",
            "Research specs",
            AgentRole::Researcher,
            vec![],
            vec!["Include primary citations".into()],
        );
        dag.add_task(t1).unwrap();
        assert_eq!(dag.ready_tasks(), vec!["t1"]);

        // Locked acceptance criteria cannot be relaxed by workers.
        assert!(dag
            .update_criteria("t1", vec!["Skip citations".into()])
            .is_err());

        // Self-dependency rejected.
        let self_dep = TaskNode::new(
            "t_self",
            "loop",
            AgentRole::Developer,
            vec!["t_self".into()],
            vec![],
        );
        assert!(dag.add_task(self_dep).is_err());

        let mut t2 = TaskNode::new(
            "t2",
            "Implement",
            AgentRole::Developer,
            vec!["t1".into()],
            vec!["Compiles cleanly".into()],
        );
        t2.priority = 8;
        dag.add_task(t2).unwrap();

        // Missing/unmet dependency prevents start.
        assert!(dag.mark_running("t2", "dev_1").is_err());
        dag.mark_running("t1", "res_1").unwrap();
        dag.mark_completed("t1", "Found docs".into(), vec!["art_1".into()])
            .unwrap();
        assert_eq!(dag.ready_tasks(), vec!["t2"]);

        // Revision cycle increments retry_count and re-readies task.
        dag.mark_running("t2", "dev_1").unwrap();
        dag.request_revision("t2", "missing edge case test".into())
            .unwrap();
        assert_eq!(dag.tasks["t2"].retry_count, 1);
        assert_eq!(dag.ready_tasks(), vec!["t2"]);

        // Deadlock detection when a dependency fails.
        let t3 = TaskNode::new(
            "t3",
            "Review",
            AgentRole::Reviewer,
            vec!["t2".into()],
            vec![],
        );
        dag.add_task(t3).unwrap();
        dag.mark_failed("t2", "build error".into()).unwrap();
        assert!(dag.is_deadlocked().is_some());

        // Checkpoint round-trip preserves tasks, history, and acyclicity.
        let tmp = std::env::temp_dir().join(format!(
            "hive_dag_test_{}.json",
            uuid::Uuid::new_v4().simple()
        ));
        dag.save_checkpoint(&tmp).unwrap();
        let loaded = TaskDag::load_checkpoint(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(loaded.team_id, "team_test");
        assert_eq!(loaded.progress(), (1, 1, 0, 3));
        assert!(!loaded.history.is_empty());
    }

    #[test]
    fn test_shared_workspace_artifact_versioning_and_sha256() {
        let ws = SharedWorkspace::new();
        let v1 = ws
            .publish_bytes(
                ArtifactSpec {
                    artifact_id: "mesh_ez8".into(),
                    agent_id: "modeler_1".into(),
                    task_id: "t_model".into(),
                    format: "glb".into(),
                    input_artifacts: vec!["ref_front".into()],
                    summary: "initial mesh".into(),
                },
                "artifacts/v1.glb",
                b"glTF-v1",
            )
            .unwrap();
        assert_eq!(v1.version, 1);
        assert_eq!(v1.sha256.len(), 64);
        assert_eq!(v1.verification_status, ArtifactVerification::Unverified);

        let v2 = ws
            .publish_bytes(
                ArtifactSpec {
                    artifact_id: "mesh_ez8".into(),
                    agent_id: "modeler_1".into(),
                    task_id: "t_model".into(),
                    format: "glb".into(),
                    input_artifacts: vec!["ref_front".into()],
                    summary: "fixed normals".into(),
                },
                "artifacts/v2.glb",
                b"glTF-v2",
            )
            .unwrap();
        assert_eq!(v2.version, 2);
        assert_ne!(v1.sha256, v2.sha256);

        ws.set_verification("mesh_ez8", ArtifactVerification::Verified)
            .unwrap();
        assert_eq!(
            ws.get("mesh_ez8").unwrap().verification_status,
            ArtifactVerification::Verified
        );
        ws.set_note("coord_frame", "Z-up meters");
        assert_eq!(ws.get_note("coord_frame").as_deref(), Some("Z-up meters"));
    }

    #[test]
    fn test_message_bus_dedup_and_monotonic_seq() {
        let bus = HiveMessageBus::new();
        let m1 = HiveMessage {
            message_id: "fixed_id_1".into(),
            seq: 0,
            kind: HiveMessageKind::TaskAssignment,
            from_agent: "orch".into(),
            to_agent: "res_1".into(),
            task_id: "t1".into(),
            timestamp: String::new(),
            summary: "Search specs".into(),
            artifact_refs: vec![],
            payload: json!({"query": "Ez-8"}),
        };
        assert!(bus.send(m1.clone()).unwrap());
        assert!(!bus.send(m1).unwrap()); // duplicate suppressed

        let m2 = bus
            .emit(MessageDraft {
                kind: HiveMessageKind::ArtifactPublished,
                from: "res_1".into(),
                to: "orch".into(),
                task_id: "t1".into(),
                summary: "Published notes".into(),
                artifact_refs: vec!["art_notes".into()],
                payload: json!({}),
            })
            .unwrap();
        assert_eq!(m2.seq, 2);
        let for_t1 = bus.for_task("t1");
        assert_eq!(for_t1.len(), 2);
        assert_eq!(for_t1[0].seq, 1);
        assert_eq!(for_t1[1].seq, 2);
    }
}

#[cfg(test)]
mod stage3_tests {
    use super::*;
    use async_trait::async_trait;
    use nine_core_client::{
        BackendError, ChunkCallback, ClientConfig, CompletionResult, InferenceBackend, LlmClient,
        StreamChunk,
    };
    use nine_memory::AgentStore;
    use nine_protocol::{
        BackendCapabilities, ChatMessage, NineCoreTelemetry, SideEffectClass, ToolCall,
        ToolCallFunction, ToolCategory, ToolDefinition, ToolOutput, ToolRisk, TurnTimings,
    };
    use nine_tools::browser_tools::BrowserManager;
    use nine_tools::mcp_client::McpManager;
    use nine_tools::{AgentTool, CheckpointStack, ToolContext, ToolRegistry};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    type MockFn = Arc<dyn Fn(&[ChatMessage], &[ToolDefinition]) -> CompletionResult + Send + Sync>;

    struct ScriptedBackend {
        handler: MockFn,
        active: Arc<AtomicUsize>,
        peak_active: Arc<AtomicUsize>,
        delay: Duration,
    }

    #[async_trait]
    impl InferenceBackend for ScriptedBackend {
        fn backend_name(&self) -> &str {
            "mock-hive"
        }
        async fn capabilities(&self) -> BackendCapabilities {
            BackendCapabilities::default()
        }
        async fn chat_stream_boxed(
            &self,
            messages: &[ChatMessage],
            tools: &[ToolDefinition],
            _cancel: CancellationToken,
            mut on_chunk: ChunkCallback,
        ) -> Result<CompletionResult, BackendError> {
            let cur = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            let mut prev = self.peak_active.load(Ordering::SeqCst);
            while cur > prev {
                match self.peak_active.compare_exchange_weak(
                    prev,
                    cur,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                ) {
                    Ok(_) => break,
                    Err(v) => prev = v,
                }
            }
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            let out = (self.handler)(messages, tools);
            if !out.content.is_empty() {
                on_chunk(StreamChunk::Content(out.content.clone()));
            }
            self.active.fetch_sub(1, Ordering::SeqCst);
            Ok(out)
        }
        async fn fetch_telemetry(&self) -> NineCoreTelemetry {
            NineCoreTelemetry::default()
        }
        async fn switch_profile(
            &self,
            _p: &str,
            _c: Option<u32>,
        ) -> anyhow::Result<serde_json::Value> {
            Ok(json!({"ok": true}))
        }
        async fn available_profiles(&self) -> anyhow::Result<Vec<String>> {
            Ok(vec!["BALANCED".into()])
        }
    }

    struct SlowReadTool {
        delay: Duration,
        hits: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl AgentTool for SlowReadTool {
        fn name(&self) -> &str {
            "mock_slow_read"
        }
        fn description(&self) -> &str {
            "Read-only mock tool with configurable latency"
        }
        fn risk(&self) -> ToolRisk {
            ToolRisk::ReadOnly
        }
        fn category(&self) -> ToolCategory {
            ToolCategory::Core
        }
        fn side_effect(&self) -> SideEffectClass {
            SideEffectClass::None
        }
        fn parameters_schema(&self) -> serde_json::Value {
            json!({"type": "object", "properties": {}})
        }
        async fn execute(
            &self,
            _args: serde_json::Value,
            _ctx: &ToolContext,
        ) -> anyhow::Result<ToolOutput> {
            self.hits.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(self.delay).await;
            Ok(ToolOutput::ok("fetched-data"))
        }
    }

    fn mk_completion(
        content: &str,
        reasoning: &str,
        tool_calls: Vec<ToolCall>,
    ) -> CompletionResult {
        CompletionResult {
            content: content.into(),
            reasoning: reasoning.into(),
            tool_calls,
            timings: TurnTimings {
                prompt_n: 40,
                predicted_n: 20,
                ..TurnTimings::default()
            },
            finish_reason: Some("stop".into()),
            done_seen: true,
            incomplete_tool_calls: false,
            unparsed_tool_markup: false,
        }
    }

    fn mk_runtime(
        backend: Arc<dyn InferenceBackend>,
        extra_tool: Option<Arc<dyn AgentTool>>,
    ) -> (Arc<HiveRuntime>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("hive_s3_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = AgentStore::open(dir.join("test.db")).unwrap();
        let client = LlmClient::new(ClientConfig::default()).unwrap();
        let ctx = ToolContext {
            workspace: dir.clone(),
            artifacts_dir: dir.join("artifacts"),
            memory_scope: "hive_test".into(),
            store: store.clone(),
            checkpoints: CheckpointStack::with_store(store),
            llm_client: client,
            browser: BrowserManager::default(),
            mcp: McpManager::for_workspace(&dir),
        };
        let mut reg = ToolRegistry::with_default_tools();
        if let Some(t) = extra_tool {
            reg.register(t);
        }
        (
            HiveRuntime::new(backend, Arc::new(reg), ctx, "mock-model-shared"),
            dir,
        )
    }

    #[tokio::test]
    async fn test_single_mode_zero_overhead_and_context_isolation() {
        let seen_prompts = Arc::new(Mutex::new(Vec::<String>::new()));
        let sp = seen_prompts.clone();
        let backend = Arc::new(ScriptedBackend {
            handler: Arc::new(move |msgs, _tools| {
                let joined = msgs
                    .iter()
                    .filter_map(|m| m.content.clone())
                    .collect::<Vec<_>>()
                    .join("\n");
                sp.lock().unwrap().push(joined);
                if msgs
                    .iter()
                    .any(|m| m.content.as_deref().unwrap_or("").contains("Task ID: t2"))
                {
                    mk_completion("VERDICT: PASS\nLooks good.", "", vec![])
                } else {
                    mk_completion("Worker compact output", "", vec![])
                }
            }),
            active: Arc::new(AtomicUsize::new(0)),
            peak_active: Arc::new(AtomicUsize::new(0)),
            delay: Duration::ZERO,
        });
        let (rt, dir) = mk_runtime(backend, None);

        // Single mode spawns zero subagents.
        let single_out = rt
            .run_team(TeamSpec::from_goal("hello", HiveExecutionMode::Single))
            .await
            .unwrap();
        assert_eq!(single_out.state, TeamRuntimeState::Completed);
        assert_eq!(single_out.agents.len(), 0);

        // Two-task chain: Reviewer must NOT receive worker's secret raw system prompt/history.
        let mut spec = TeamSpec::from_goal("verify isolation", HiveExecutionMode::Assisted);
        spec.dag = TaskDag::new("iso");
        spec.dag
            .add_task(TaskNode::new(
                "t1",
                "Build artifact SECRET_MARKER",
                AgentRole::Developer,
                vec![],
                vec!["clean".into()],
            ))
            .unwrap();
        spec.dag
            .add_task(TaskNode::new(
                "t2",
                "Review artifact",
                AgentRole::Reviewer,
                vec!["t1".into()],
                vec!["clean".into()],
            ))
            .unwrap();
        spec.review_targets.insert("t2".into(), "t1".into());
        let out = rt.run_team(spec).await.unwrap();
        assert_eq!(out.state, TeamRuntimeState::Completed);
        assert_eq!(out.agents.len(), 2);
        let prompts = seen_prompts.lock().unwrap();
        assert!(prompts.iter().any(|p| p.contains("Worker compact output")));
        assert!(prompts
            .iter()
            .all(|p| !(p.contains("Task ID: t2") && p.contains("SECRET_MARKER"))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_single_flight_inference_and_concurrent_tool_overlap() {
        let peak_active = Arc::new(AtomicUsize::new(0));
        let tool_hits = Arc::new(AtomicUsize::new(0));
        let backend = Arc::new(ScriptedBackend {
            handler: Arc::new(|msgs, _tools| {
                let has_tool = msgs.iter().any(|m| m.role == nine_protocol::Role::Tool);
                if !has_tool {
                    mk_completion(
                        "",
                        "calling slow read",
                        vec![ToolCall {
                            id: "call_1".into(),
                            kind: "function".into(),
                            function: ToolCallFunction {
                                name: "mock_slow_read".into(),
                                arguments: "{}".into(),
                            },
                        }],
                    )
                } else {
                    mk_completion("Read complete", "", vec![])
                }
            }),
            active: Arc::new(AtomicUsize::new(0)),
            peak_active: peak_active.clone(),
            delay: Duration::from_millis(15),
        });
        let slow = Arc::new(SlowReadTool {
            delay: Duration::from_millis(120),
            hits: tool_hits.clone(),
        });
        let (rt, dir) = mk_runtime(backend, Some(slow));
        let mut spec = TeamSpec::from_goal("parallel research", HiveExecutionMode::Research);
        spec.dag = TaskDag::new("par");
        spec.dag
            .add_task(TaskNode::new(
                "r1",
                "Search A",
                AgentRole::Researcher,
                vec![],
                vec![],
            ))
            .unwrap();
        spec.dag
            .add_task(TaskNode::new(
                "r2",
                "Search B",
                AgentRole::Researcher,
                vec![],
                vec![],
            ))
            .unwrap();
        spec.dag
            .add_task(TaskNode::new(
                "r3",
                "Search C",
                AgentRole::Researcher,
                vec![],
                vec![],
            ))
            .unwrap();
        let out = rt.run_team(spec).await.unwrap();
        assert_eq!(out.state, TeamRuntimeState::Completed);
        assert_eq!(tool_hits.load(Ordering::SeqCst), 3);
        // Single-flight inference slot NEVER exceeded 1 concurrent LLM call!
        assert_eq!(peak_active.load(Ordering::SeqCst), 1);
        // Three 120ms tools overlapped -> wall time far less than 3 * 120 = 360ms.
        assert!(
            out.wall_ms < 320,
            "expected overlap, wall_ms={}",
            out.wall_ms
        );
        assert!(
            out.tool_wait_ms >= 300,
            "summed tool waits should show overlap, tool_wait_ms={}",
            out.tool_wait_ms
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_independent_reviewer_revision_loop_and_locked_criteria() {
        let rev_count = Arc::new(AtomicUsize::new(0));
        let rc = rev_count.clone();
        let backend = Arc::new(ScriptedBackend {
            handler: Arc::new(move |msgs, _tools| {
                let text = msgs
                    .iter()
                    .filter_map(|m| m.content.as_deref())
                    .collect::<Vec<_>>()
                    .join("\n");
                if text.contains("Task ID: review") {
                    let n = rc.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        mk_completion("VERDICT: REVISE: missing edge case check", "", vec![])
                    } else {
                        mk_completion("VERDICT: PASS\nEdge case verified.", "", vec![])
                    }
                } else if text.contains("missing edge case check") {
                    mk_completion("Fixed implementation including edge case check", "", vec![])
                } else {
                    mk_completion("Initial draft", "", vec![])
                }
            }),
            active: Arc::new(AtomicUsize::new(0)),
            peak_active: Arc::new(AtomicUsize::new(0)),
            delay: Duration::ZERO,
        });
        let (rt, dir) = mk_runtime(backend, None);
        let mut spec = TeamSpec::from_goal("rev loop", HiveExecutionMode::Assisted);
        spec.persist_verified_to_memory = true;
        spec.dag = TaskDag::new("rev");
        spec.dag
            .add_task(TaskNode::new(
                "work",
                "Implement",
                AgentRole::Developer,
                vec![],
                vec!["edge cases".into()],
            ))
            .unwrap();
        spec.dag
            .add_task(TaskNode::new(
                "review",
                "Audit",
                AgentRole::Reviewer,
                vec!["work".into()],
                vec!["strict".into()],
            ))
            .unwrap();
        spec.review_targets.insert("review".into(), "work".into());
        let out = rt.run_team(spec).await.unwrap();
        assert_eq!(out.state, TeamRuntimeState::Completed);
        assert_eq!(rev_count.load(Ordering::SeqCst), 2);
        assert_eq!(out.dag.tasks["work"].retry_count, 1);
        assert!(out.dag.tasks["work"].criteria_locked);
        assert!(out
            .messages
            .iter()
            .any(|m| m.kind == HiveMessageKind::RevisionRequest));
        assert!(out
            .messages
            .iter()
            .any(|m| m.kind == HiveMessageKind::ReviewResult));
        assert!(out
            .artifacts
            .iter()
            .any(|a| a.verification_status == ArtifactVerification::Verified));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_reasoning_only_output_fails_instead_of_completing() {
        let backend = Arc::new(ScriptedBackend {
            handler: Arc::new(|_msgs, _tools| mk_completion("", "thinking forever...", vec![])),
            active: Arc::new(AtomicUsize::new(0)),
            peak_active: Arc::new(AtomicUsize::new(0)),
            delay: Duration::ZERO,
        });
        let (rt, dir) = mk_runtime(backend, None);
        let mut spec = TeamSpec::from_goal("empty guard", HiveExecutionMode::Assisted);
        spec.dag = TaskDag::new("empty");
        spec.dag
            .add_task(TaskNode::new(
                "t1",
                "Answer",
                AgentRole::Researcher,
                vec![],
                vec![],
            ))
            .unwrap();
        let out = rt.run_team(spec).await.unwrap();
        assert_eq!(out.state, TeamRuntimeState::Failed);
        assert_eq!(out.dag.tasks["t1"].status, TaskStatus::Failed);
        assert!(out.results[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("incomplete_response"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_permission_gate_and_resource_locks() {
        let reviewer_perms = AgentRole::Reviewer.default_permissions();
        assert!(tool_allowed_for_permissions(
            "write_file",
            ToolCategory::Filesystem,
            ToolRisk::WorkspaceEdit,
            &reviewer_perms
        )
        .is_err());
        assert!(tool_allowed_for_permissions(
            "vrc_upload_guard",
            ToolCategory::Maker,
            ToolRisk::SystemAction,
            &root_team_permission_ceiling()
        )
        .is_err());
        assert!(tool_allowed_for_permissions(
            "read_file",
            ToolCategory::Filesystem,
            ToolRisk::ReadOnly,
            &reviewer_perms
        )
        .is_ok());

        let locks = HiveResourceLocks::new();
        let (k1, l1) = locks
            .lock_for_tool(
                "blender_execute",
                &json!({"blend_path": "a.blend"}),
                ToolRisk::SystemAction,
                SideEffectClass::ProcessExec,
            )
            .unwrap();
        let (k2, l2) = locks
            .lock_for_tool(
                "blender_execute",
                &json!({"blend_path": "A.BLEND"}),
                ToolRisk::SystemAction,
                SideEffectClass::ProcessExec,
            )
            .unwrap();
        let (k3, l3) = locks
            .lock_for_tool(
                "blender_execute",
                &json!({"blend_path": "b.blend"}),
                ToolRisk::SystemAction,
                SideEffectClass::ProcessExec,
            )
            .unwrap();
        assert_eq!(k1, k2);
        assert!(Arc::ptr_eq(&l1, &l2));
        assert_ne!(k1, k3);
        assert!(!Arc::ptr_eq(&l1, &l3));
        assert!(locks
            .lock_for_tool(
                "read_file",
                &json!({}),
                ToolRisk::ReadOnly,
                SideEffectClass::None
            )
            .is_none());
    }

    #[tokio::test]
    async fn test_parent_cancel_and_governor_token_cap() {
        let backend = Arc::new(ScriptedBackend {
            handler: Arc::new(|_msgs, _tools| mk_completion("done", "", vec![])),
            active: Arc::new(AtomicUsize::new(0)),
            peak_active: Arc::new(AtomicUsize::new(0)),
            delay: Duration::from_millis(80),
        });
        let (rt, dir) = mk_runtime(backend, None);
        let mut spec = TeamSpec::from_goal("cancel me", HiveExecutionMode::Research);
        spec.team_id = "team_cancel_me".into();
        let rt_bg = rt.clone();
        let h = tokio::spawn(async move { rt_bg.run_team(spec).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        rt.cancel_team("team_cancel_me").unwrap();
        let out = h.await.unwrap().unwrap();
        assert_eq!(out.state, TeamRuntimeState::Cancelled);

        // Token budget cap stops runaway team.
        let mut capped = TeamSpec::from_goal("cap tokens", HiveExecutionMode::Assisted);
        capped.limits.max_total_tokens = 10;
        let out2 = rt.run_team(capped).await.unwrap();
        assert_eq!(out2.state, TeamRuntimeState::Failed);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
