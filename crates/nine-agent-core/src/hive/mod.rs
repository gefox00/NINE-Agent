//! PROJECT SEPT — HIVE: Collaborative Multi-Agent Architecture.
//!
//! - Stage 1: Core types, 13 roles, checked 12-state lifecycle, permission subsetting,
//!   `ResourceGovernor`, and single-flight priority `InferenceScheduler`.
//! - Stage 2: `TaskDag`, `SharedWorkspace` (content-addressed artifacts), and structured
//!   `HiveMessageBus` protocol.

pub mod dag;
pub mod governor;
pub mod protocol;
pub mod scheduler;
pub mod types;
pub mod workspace;

pub use dag::{DagChangeEvent, TaskDag, TaskNode, TaskStatus};
pub use governor::{GovernorLimits, GovernorSnapshot, GovernorUsage, ResourceGovernor};
pub use protocol::{HiveMessage, HiveMessageBus, HiveMessageKind, MessageDraft};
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
