//! HIVE Resource Governor: prevents runaway spawning, recursion, token/time/tool/API blowups,
//! and RAM/VRAM exhaustion. Subagents hold NO handle to mutate governor limits.

use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GovernorLimits {
    pub max_concurrent_agents: usize,
    pub max_total_agents: usize,
    pub max_delegation_depth: usize,
    pub max_tasks: usize,
    pub max_iterations_per_task: usize,
    pub max_total_tokens: usize,
    pub max_wall_clock_secs: u64,
    pub max_tool_calls: usize,
    pub max_external_api_calls: usize,
    pub max_ram_load_pct: u8,
    pub min_free_vram_mib: f64,
    pub max_cost_usd: f64,
}

impl Default for GovernorLimits {
    /// Conservative local-first defaults tuned for RTX 4070 Ti SUPER + RTX 3060 (`parallel=1`).
    fn default() -> Self {
        Self {
            max_concurrent_agents: 4,
            max_total_agents: 12,
            max_delegation_depth: 2,
            max_tasks: 24,
            max_iterations_per_task: 3,
            max_total_tokens: 96_000,
            max_wall_clock_secs: 600,
            max_tool_calls: 64,
            max_external_api_calls: 24,
            max_ram_load_pct: 92,
            min_free_vram_mib: 384.0,
            max_cost_usd: 0.0, // zero paid APIs allowed without explicit override
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GovernorUsage {
    pub active_agents: usize,
    pub spawned_agents: usize,
    pub tasks_created: usize,
    pub total_tokens: usize,
    pub tool_calls: usize,
    pub external_api_calls: usize,
    pub cost_usd: f64,
    pub elapsed_secs: u64,
    pub last_ram_load_pct: Option<u8>,
    pub last_free_vram_mib: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GovernorSnapshot {
    pub limits: GovernorLimits,
    pub usage: GovernorUsage,
}

#[derive(Debug, Clone)]
struct Inner {
    usage: GovernorUsage,
    started_at: Instant,
}

#[derive(Clone)]
pub struct ResourceGovernor {
    limits: GovernorLimits,
    inner: Arc<Mutex<Inner>>,
}

impl ResourceGovernor {
    pub fn new(limits: GovernorLimits) -> Self {
        Self {
            limits,
            inner: Arc::new(Mutex::new(Inner {
                usage: GovernorUsage::default(),
                started_at: Instant::now(),
            })),
        }
    }

    pub fn limits(&self) -> &GovernorLimits {
        &self.limits
    }

    /// Attempts to reserve a spawn slot enforcing concurrency, total agents, depth, time, RAM, VRAM.
    pub fn try_acquire_agent(&self, delegation_depth: usize) -> Result<(), String> {
        if delegation_depth > self.limits.max_delegation_depth {
            return Err(format!(
                "Delegation depth {delegation_depth} exceeds max_delegation_depth ({})",
                self.limits.max_delegation_depth
            ));
        }
        let mut g = self
            .inner
            .lock()
            .map_err(|_| "governor mutex poisoned".to_string())?;
        let elapsed = g.started_at.elapsed().as_secs();
        g.usage.elapsed_secs = elapsed;
        if elapsed >= self.limits.max_wall_clock_secs {
            return Err(format!(
                "Team wall-clock budget exceeded ({elapsed}s >= {}s)",
                self.limits.max_wall_clock_secs
            ));
        }
        if g.usage.spawned_agents >= self.limits.max_total_agents {
            return Err(format!(
                "max_total_agents ({}) reached",
                self.limits.max_total_agents
            ));
        }
        if g.usage.active_agents >= self.limits.max_concurrent_agents {
            return Err(format!(
                "max_concurrent_agents ({}) reached",
                self.limits.max_concurrent_agents
            ));
        }
        if let Some(ram) = g.usage.last_ram_load_pct {
            if ram > self.limits.max_ram_load_pct {
                return Err(format!(
                    "Host RAM load {ram}% exceeds governor cap {}%",
                    self.limits.max_ram_load_pct
                ));
            }
        }
        if let Some(vram) = g.usage.last_free_vram_mib {
            if vram < self.limits.min_free_vram_mib {
                return Err(format!(
                    "Free VRAM {vram:.0} MiB below governor floor {:.0} MiB",
                    self.limits.min_free_vram_mib
                ));
            }
        }
        g.usage.spawned_agents += 1;
        g.usage.active_agents += 1;
        Ok(())
    }

    pub fn release_agent(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.usage.active_agents = g.usage.active_agents.saturating_sub(1);
        }
    }

    pub fn reserve_task(&self) -> Result<(), String> {
        let mut g = self
            .inner
            .lock()
            .map_err(|_| "governor mutex poisoned".to_string())?;
        if g.usage.tasks_created >= self.limits.max_tasks {
            return Err(format!("max_tasks ({}) reached", self.limits.max_tasks));
        }
        g.usage.tasks_created += 1;
        Ok(())
    }

    pub fn check_retry(&self, next_retry_count: usize) -> Result<(), String> {
        if next_retry_count > self.limits.max_iterations_per_task {
            return Err(format!(
                "Task retry {next_retry_count} exceeds max_iterations_per_task ({})",
                self.limits.max_iterations_per_task
            ));
        }
        Ok(())
    }

    pub fn record_tokens(&self, tokens: usize) -> Result<(), String> {
        let mut g = self
            .inner
            .lock()
            .map_err(|_| "governor mutex poisoned".to_string())?;
        g.usage.total_tokens = g.usage.total_tokens.saturating_add(tokens);
        if g.usage.total_tokens > self.limits.max_total_tokens {
            return Err(format!(
                "Token budget exceeded ({} > {})",
                g.usage.total_tokens, self.limits.max_total_tokens
            ));
        }
        Ok(())
    }

    pub fn record_tool_call(&self, external_api: bool, cost_usd: f64) -> Result<(), String> {
        let mut g = self
            .inner
            .lock()
            .map_err(|_| "governor mutex poisoned".to_string())?;
        g.usage.tool_calls += 1;
        if g.usage.tool_calls > self.limits.max_tool_calls {
            return Err(format!(
                "max_tool_calls ({}) exceeded",
                self.limits.max_tool_calls
            ));
        }
        if external_api {
            g.usage.external_api_calls += 1;
            if g.usage.external_api_calls > self.limits.max_external_api_calls {
                return Err(format!(
                    "max_external_api_calls ({}) exceeded",
                    self.limits.max_external_api_calls
                ));
            }
        }
        if cost_usd > 0.0 {
            g.usage.cost_usd += cost_usd;
            if g.usage.cost_usd > self.limits.max_cost_usd {
                return Err(format!(
                    "Cost ceiling exceeded (${:.4} > ${:.4})",
                    g.usage.cost_usd, self.limits.max_cost_usd
                ));
            }
        }
        Ok(())
    }

    pub fn update_host_metrics(&self, ram_load_pct: Option<u8>, free_vram_mib: Option<f64>) {
        if let Ok(mut g) = self.inner.lock() {
            g.usage.last_ram_load_pct = ram_load_pct;
            g.usage.last_free_vram_mib = free_vram_mib;
            g.usage.elapsed_secs = g.started_at.elapsed().as_secs();
        }
    }

    pub fn snapshot(&self) -> GovernorSnapshot {
        let usage = self
            .inner
            .lock()
            .map(|mut g| {
                g.usage.elapsed_secs = g.started_at.elapsed().as_secs();
                g.usage.clone()
            })
            .unwrap_or_default();
        GovernorSnapshot {
            limits: self.limits.clone(),
            usage,
        }
    }
}
