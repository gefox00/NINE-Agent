//! PROJECT SEPT — HIVE: Collaborative Multi-Agent Architecture.
//!
//! Stage 1: Core types, 13 roles, checked 12-state lifecycle, permission subsetting,
//! `ResourceGovernor`, and single-flight priority `InferenceScheduler`.

pub mod governor;
pub mod scheduler;
pub mod types;

pub use governor::{GovernorLimits, GovernorSnapshot, GovernorUsage, ResourceGovernor};
pub use scheduler::{InferencePermit, InferencePriority, InferenceScheduler, SchedulerStats};
pub use types::{
    recommend_hive_mode, AgentProfile, AgentResult, AgentRole, AgentSnapshot, AgentState,
    HiveExecutionMode, Permission, PermissionSet,
};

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
