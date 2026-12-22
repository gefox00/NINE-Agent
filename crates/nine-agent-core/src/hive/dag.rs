//! HIVE Stage 2 Task DAG:
//! Directed acyclic graph with Kahn cycle detection, deadlock detection,
//! locked acceptance criteria, failure replanning/reassignment, artifact reuse,
//! revision history, and JSON checkpoint save/load.

use super::types::{AgentRole, Permission};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    Ready,
    Running,
    WaitingForReview,
    RevisionRequested,
    WaitingForApproval,
    Completed,
    Failed,
    Cancelled,
}

impl TaskStatus {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskNode {
    pub task_id: String,
    pub parent_task_id: Option<String>,
    pub objective: String,
    pub assigned_role: AgentRole,
    pub assigned_agent: Option<String>,
    #[serde(default)]
    pub dependencies: Vec<String>,
    #[serde(default)]
    pub inputs: Vec<String>,
    #[serde(default)]
    pub expected_outputs: Vec<String>,
    /// Locked before worker execution starts (worker cannot relax criteria!).
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
    pub criteria_locked: bool,
    pub priority: u8,
    pub status: TaskStatus,
    pub retry_count: usize,
    pub token_budget: usize,
    #[serde(default)]
    pub required_permissions: BTreeSet<Permission>,
    pub deadline_epoch_ms: Option<i64>,
    #[serde(default)]
    pub artifact_refs: Vec<String>,
    pub partial_output: Option<String>,
    pub last_error: Option<String>,
}

impl TaskNode {
    pub fn new(
        task_id: impl Into<String>,
        objective: impl Into<String>,
        role: AgentRole,
        dependencies: Vec<String>,
        acceptance_criteria: Vec<String>,
    ) -> Self {
        Self {
            task_id: task_id.into(),
            parent_task_id: None,
            objective: objective.into(),
            assigned_role: role,
            assigned_agent: None,
            dependencies,
            inputs: Vec::new(),
            expected_outputs: Vec::new(),
            acceptance_criteria,
            criteria_locked: false,
            priority: 5,
            status: TaskStatus::Pending,
            retry_count: 0,
            token_budget: 8_000,
            required_permissions: BTreeSet::new(),
            deadline_epoch_ms: None,
            artifact_refs: Vec::new(),
            partial_output: None,
            last_error: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DagChangeEvent {
    pub at: String,
    pub task_id: String,
    pub kind: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TaskDag {
    pub team_id: String,
    pub tasks: BTreeMap<String, TaskNode>,
    pub history: Vec<DagChangeEvent>,
}

impl TaskDag {
    pub fn new(team_id: impl Into<String>) -> Self {
        Self {
            team_id: team_id.into(),
            tasks: BTreeMap::new(),
            history: Vec::new(),
        }
    }

    fn log(&mut self, task_id: &str, kind: &str, detail: impl Into<String>) {
        self.history.push(DagChangeEvent {
            at: Utc::now().to_rfc3339(),
            task_id: task_id.to_string(),
            kind: kind.to_string(),
            detail: detail.into(),
        });
    }

    /// Inserts a task node and validates no cycles or self-dependencies are introduced.
    pub fn add_task(&mut self, mut node: TaskNode) -> Result<(), String> {
        if self.tasks.contains_key(&node.task_id) {
            return Err(format!("Duplicate task_id '{}'", node.task_id));
        }
        if node.dependencies.iter().any(|d| d == &node.task_id) {
            return Err(format!("Task '{}' depends on itself", node.task_id));
        }
        node.criteria_locked = !node.acceptance_criteria.is_empty();
        let id = node.task_id.clone();
        self.tasks.insert(id.clone(), node);
        if let Err(e) = self.validate_acyclic() {
            self.tasks.remove(&id);
            return Err(e);
        }
        self.log(&id, "added", "task inserted into DAG");
        self.refresh_ready();
        Ok(())
    }

    /// Locks acceptance criteria (prevents worker tampering after start).
    pub fn lock_criteria(&mut self, task_id: &str) -> Result<(), String> {
        let t = self
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| format!("Unknown task '{task_id}'"))?;
        t.criteria_locked = true;
        self.log(task_id, "criteria_locked", "acceptance criteria frozen");
        Ok(())
    }

    /// Rejects any attempt to alter acceptance criteria once locked.
    pub fn update_criteria(&mut self, task_id: &str, criteria: Vec<String>) -> Result<(), String> {
        let t = self
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| format!("Unknown task '{task_id}'"))?;
        if t.criteria_locked {
            return Err(format!(
                "Acceptance criteria for task '{task_id}' are locked and cannot be modified by workers"
            ));
        }
        t.acceptance_criteria = criteria;
        t.criteria_locked = true;
        self.log(
            task_id,
            "criteria_set",
            "acceptance criteria set and locked",
        );
        Ok(())
    }

    /// Kahn's algorithm verifying the DAG contains no dependency cycles.
    pub fn validate_acyclic(&self) -> Result<(), String> {
        let mut indegree: HashMap<&str, usize> = HashMap::new();
        let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
        for id in self.tasks.keys() {
            indegree.insert(id.as_str(), 0);
        }
        for (id, node) in &self.tasks {
            for dep in &node.dependencies {
                if !self.tasks.contains_key(dep) {
                    continue;
                }
                *indegree.entry(id.as_str()).or_default() += 1;
                adj.entry(dep.as_str()).or_default().push(id.as_str());
            }
        }
        let mut q: VecDeque<&str> = indegree
            .iter()
            .filter_map(|(&id, &deg)| if deg == 0 { Some(id) } else { None })
            .collect();
        let mut visited = 0usize;
        while let Some(u) = q.pop_front() {
            visited += 1;
            if let Some(vs) = adj.get(u) {
                for &v in vs {
                    if let Some(deg) = indegree.get_mut(v) {
                        *deg -= 1;
                        if *deg == 0 {
                            q.push_back(v);
                        }
                    }
                }
            }
        }
        if visited != self.tasks.len() {
            return Err("Cycle detected in TaskDag dependencies".into());
        }
        Ok(())
    }

    pub fn refresh_ready(&mut self) {
        let completed: BTreeSet<String> = self
            .tasks
            .iter()
            .filter(|(_, t)| t.status == TaskStatus::Completed)
            .map(|(id, _)| id.clone())
            .collect();
        let mut promoted = Vec::new();
        for (id, t) in &mut self.tasks {
            if t.status == TaskStatus::Pending || t.status == TaskStatus::RevisionRequested {
                let deps_ok = t.dependencies.iter().all(|d| completed.contains(d));
                if deps_ok {
                    t.status = TaskStatus::Ready;
                    promoted.push(id.clone());
                }
            }
        }
        for id in promoted {
            self.log(&id, "ready", "all dependencies completed");
        }
    }

    /// Returns task IDs ready to execute in priority-descending order.
    pub fn ready_tasks(&self) -> Vec<String> {
        let mut ready: Vec<&TaskNode> = self
            .tasks
            .values()
            .filter(|t| t.status == TaskStatus::Ready)
            .collect();
        ready.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| a.task_id.cmp(&b.task_id))
        });
        ready.into_iter().map(|t| t.task_id.clone()).collect()
    }

    /// Detects deadlock: unfinished tasks remain, none are Ready/Running/WaitingForApproval,
    /// and every pending task waits on missing/failed/cancelled or mutually blocked deps.
    pub fn is_deadlocked(&self) -> Option<String> {
        let active = self.tasks.values().any(|t| {
            matches!(
                t.status,
                TaskStatus::Ready
                    | TaskStatus::Running
                    | TaskStatus::WaitingForReview
                    | TaskStatus::RevisionRequested
                    | TaskStatus::WaitingForApproval
            )
        });
        if active {
            return None;
        }
        let pending: Vec<&TaskNode> = self
            .tasks
            .values()
            .filter(|t| t.status == TaskStatus::Pending)
            .collect();
        if pending.is_empty() {
            return None;
        }
        let blocked: Vec<String> = pending
            .iter()
            .map(|t| {
                let missing: Vec<String> = t
                    .dependencies
                    .iter()
                    .filter(|d| {
                        self.tasks
                            .get(*d)
                            .map(|dt| dt.status != TaskStatus::Completed)
                            .unwrap_or(true)
                    })
                    .cloned()
                    .collect();
                format!("{} (waiting on {:?})", t.task_id, missing)
            })
            .collect();
        Some(format!("Deadlocked tasks: {}", blocked.join(", ")))
    }

    pub fn mark_running(&mut self, task_id: &str, agent_id: &str) -> Result<(), String> {
        let deps = self
            .tasks
            .get(task_id)
            .ok_or_else(|| format!("Unknown task '{task_id}'"))?
            .dependencies
            .clone();
        let deps_ok = deps.iter().all(|d| {
            self.tasks
                .get(d)
                .is_some_and(|x| x.status == TaskStatus::Completed)
        });
        if !deps_ok {
            return Err(format!(
                "Cannot start task '{task_id}': unsatisfied dependencies"
            ));
        }
        let t = self
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| format!("Unknown task '{task_id}'"))?;
        t.status = TaskStatus::Running;
        t.assigned_agent = Some(agent_id.to_string());
        t.criteria_locked = true;
        self.log(task_id, "running", format!("assigned to {agent_id}"));
        Ok(())
    }

    pub fn mark_completed(
        &mut self,
        task_id: &str,
        summary: String,
        artifact_refs: Vec<String>,
    ) -> Result<(), String> {
        let t = self
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| format!("Unknown task '{task_id}'"))?;
        t.status = TaskStatus::Completed;
        t.partial_output = Some(summary);
        for a in artifact_refs {
            if !t.artifact_refs.contains(&a) {
                t.artifact_refs.push(a);
            }
        }
        t.last_error = None;
        self.log(task_id, "completed", "verified completion");
        self.refresh_ready();
        Ok(())
    }

    pub fn request_revision(&mut self, task_id: &str, reason: String) -> Result<(), String> {
        let retry_num = {
            let t = self
                .tasks
                .get_mut(task_id)
                .ok_or_else(|| format!("Unknown task '{task_id}'"))?;
            t.retry_count += 1;
            t.status = TaskStatus::RevisionRequested;
            t.last_error = Some(reason.clone());
            t.retry_count
        };
        self.log(
            task_id,
            "revision_requested",
            format!("retry #{retry_num} — {reason}"),
        );
        self.refresh_ready();
        Ok(())
    }

    pub fn mark_failed(&mut self, task_id: &str, err: String) -> Result<(), String> {
        let t = self
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| format!("Unknown task '{task_id}'"))?;
        t.status = TaskStatus::Failed;
        t.last_error = Some(err.clone());
        self.log(task_id, "failed", err);
        Ok(())
    }

    pub fn reassign_role(&mut self, task_id: &str, new_role: AgentRole) -> Result<(), String> {
        let t = self
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| format!("Unknown task '{task_id}'"))?;
        if t.status == TaskStatus::Completed {
            return Err("Cannot reassign already completed task".into());
        }
        t.assigned_role = new_role;
        t.assigned_agent = None;
        t.status = TaskStatus::Pending;
        self.log(
            task_id,
            "reassigned",
            format!("role -> {}", new_role.as_str()),
        );
        self.refresh_ready();
        Ok(())
    }

    pub fn cancel_all(&mut self, reason: &str) {
        let mut ids = Vec::new();
        for (id, t) in &mut self.tasks {
            if !t.status.is_terminal() {
                t.status = TaskStatus::Cancelled;
                t.last_error = Some(reason.to_string());
                ids.push(id.clone());
            }
        }
        for id in ids {
            self.log(&id, "cancelled", reason);
        }
    }

    pub fn progress(&self) -> (usize, usize, usize, usize) {
        let total = self.tasks.len();
        let done = self
            .tasks
            .values()
            .filter(|t| t.status == TaskStatus::Completed)
            .count();
        let failed = self
            .tasks
            .values()
            .filter(|t| t.status == TaskStatus::Failed)
            .count();
        let cancelled = self
            .tasks
            .values()
            .filter(|t| t.status == TaskStatus::Cancelled)
            .count();
        (done, failed, cancelled, total)
    }

    pub fn save_checkpoint(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let raw = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path, raw).map_err(|e| e.to_string())
    }

    pub fn load_checkpoint(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let dag: Self = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        dag.validate_acyclic()?;
        Ok(dag)
    }
}
