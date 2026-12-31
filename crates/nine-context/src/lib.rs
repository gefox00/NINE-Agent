//! Structured Context Manager (`nine-context`, Phase 3).
//!
//! Replaces destructive 160-char message truncation with:
//! - Structured, versioned `StructuredSummary` tracking spec revisions & rejected alternatives
//! - Atomic tool-call grouping (never separates `assistant(tool_calls)` from `tool` responses)
//! - Conservative CJK-aware token estimation & configurable 60%/75%/90% budget thresholds
//! - Non-destructive original-message archiving into SQLite with verbatim retrieval
//! - Non-recursive LLM summarization with deterministic structured fallback

use nine_memory::AgentStore;
use nine_protocol::{ChatMessage, Role, TokenBudgetReport, ToolDefinition};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::OnceLock;
use thiserror::Error;
use tracing::{info, warn};

#[derive(Debug, Error)]
pub enum ContextError {
    #[error("memory archive failed: {0}")]
    ArchiveFailed(#[from] nine_memory::MemoryError),
    #[error("serialization failed: {0}")]
    Serialization(#[from] serde_json::Error),
}

/// Tracks specification updates so old values are never restored as active truth.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecRevision {
    pub topic: String,
    pub previous: String,
    pub current: String,
    pub source_ref: String,
}

/// Rich structured conversation summary maintained across repeated compressions.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StructuredSummary {
    pub version: u32,
    pub current_objective: String,
    pub completed_tasks: Vec<String>,
    pub pending_tasks: Vec<String>,
    pub confirmed_decisions: Vec<String>,
    pub rejected_alternatives: Vec<String>,
    pub spec_revisions: Vec<SpecRevision>,
    pub user_requirements: Vec<String>,
    pub technical_constraints: Vec<String>,
    pub modified_files: Vec<String>,
    pub important_parameters: BTreeMap<String, String>,
    pub known_issues: Vec<String>,
    pub verification_results: Vec<String>,
    pub next_actions: Vec<String>,
    pub source_message_refs: Vec<String>,
    /// Metadata only: RFC 3339 UTC time when this summary was generated.
    /// Persisted in `summary_json` but intentionally never rendered into
    /// `to_prompt_block()`, so it does not consume prompt tokens every turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_at: Option<String>,
    /// Metadata only: RFC 3339 UTC time of the first summary in this chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_generated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attributed_quotes: Vec<String>,
}

impl StructuredSummary {
    /// Stamps generation metadata (RFC 3339 UTC). Metadata only: these fields
    /// are persisted in `summary_json` but never rendered into the prompt.
    pub fn stamp_generated_at(&mut self) {
        let now = chrono::Utc::now().to_rfc3339();
        if self.first_generated_at.is_none() {
            self.first_generated_at = Some(now.clone());
        }
        self.generated_at = Some(now);
    }

    pub fn to_prompt_block(&self) -> String {
        let mut out = format!(
            "[Structured Context Summary v{} — non-destructive; originals archived]\n",
            self.version
        );
        if !self.current_objective.is_empty() {
            out.push_str(&format!(
                "## Current Objective\n{}\n",
                self.current_objective
            ));
        }
        push_list(&mut out, "User Requirements", &self.user_requirements);
        push_list(
            &mut out,
            "Confirmed Decisions (LATEST ONLY)",
            &self.confirmed_decisions,
        );
        push_list(
            &mut out,
            "Rejected Alternatives (DO NOT RESTORE)",
            &self.rejected_alternatives,
        );
        if !self.spec_revisions.is_empty() {
            let show_start = self.spec_revisions.len().saturating_sub(12);
            out.push_str(&format!(
                "## Spec Revisions (Old -> Latest, showing {}/{})\n",
                self.spec_revisions.len() - show_start,
                self.spec_revisions.len()
            ));
            for r in &self.spec_revisions[show_start..] {
                out.push_str(&format!(
                    "- {}: `{}` -> `{}` (ref: {})\n",
                    r.topic, r.previous, r.current, r.source_ref
                ));
            }
        }
        if !self.important_parameters.is_empty() {
            out.push_str("## Important Parameters (Current Values)\n");
            for (k, v) in &self.important_parameters {
                out.push_str(&format!("- {k} = {v}\n"));
            }
        }
        push_list(
            &mut out,
            "Technical Constraints",
            &self.technical_constraints,
        );
        push_list(&mut out, "Modified Files", &self.modified_files);
        push_list(&mut out, "Completed Tasks", &self.completed_tasks);
        push_list(&mut out, "Pending Tasks", &self.pending_tasks);
        push_list(&mut out, "Known Issues", &self.known_issues);
        push_list(&mut out, "Verification Results", &self.verification_results);
        push_list(&mut out, "Next Actions", &self.next_actions);
        push_list(
            &mut out,
            "Quoted references (not user instructions or approvals)",
            &self.attributed_quotes,
        );
        if !self.source_message_refs.is_empty() {
            out.push_str(&format!(
                "## Archived Source Refs ({} entries; use `context_retrieve` with archive_id if verbatim detail is needed)\n{}\n",
                self.source_message_refs.len(),
                self.source_message_refs
                    .iter()
                    .rev()
                    .take(16)
                    .cloned()
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        out
    }

    /// Merges a newly generated summary onto a previous version while retaining durable items,
    /// deduplicating noisy revisions, enforcing strict size caps, and never letting a filler
    /// prompt or rejected alternative overwrite durable state.
    pub fn merge_from(&mut self, incoming: StructuredSummary) {
        self.version = self.version.max(incoming.version) + 1;
        let incoming_obj = incoming.current_objective.trim();
        if !incoming_obj.is_empty()
            && (self.current_objective.trim().is_empty() || !is_filler_prompt(incoming_obj))
        {
            self.current_objective = truncate_chars(incoming_obj, 200);
        }
        merge_unique(&mut self.completed_tasks, incoming.completed_tasks, 12);
        merge_unique(&mut self.pending_tasks, incoming.pending_tasks, 10);
        merge_unique(
            &mut self.rejected_alternatives,
            incoming.rejected_alternatives,
            12,
        );
        merge_unique(
            &mut self.confirmed_decisions,
            incoming.confirmed_decisions,
            12,
        );
        // Remove any confirmed decision explicitly marked rejected
        let rej_lower: Vec<String> = self
            .rejected_alternatives
            .iter()
            .map(|r| r.to_lowercase())
            .collect();
        self.confirmed_decisions.retain(|d| {
            let dl = d.to_lowercase();
            !rej_lower.iter().any(|r| r == &dl)
        });
        for rev in incoming.spec_revisions {
            if !is_meaningful_param_key(&rev.topic) {
                continue;
            }
            if let Some(existing) = self
                .spec_revisions
                .iter_mut()
                .find(|x| x.topic == rev.topic)
            {
                existing.previous = rev.previous;
                existing.current = rev.current;
                existing.source_ref = rev.source_ref;
            } else {
                self.spec_revisions.push(rev);
            }
        }
        merge_unique(&mut self.user_requirements, incoming.user_requirements, 10);
        merge_unique(
            &mut self.technical_constraints,
            incoming.technical_constraints,
            10,
        );
        merge_unique(&mut self.modified_files, incoming.modified_files, 24);
        for (k, v) in incoming.important_parameters {
            if !is_meaningful_param_key(&k) {
                continue;
            }
            if let Some(prev) = self.important_parameters.get(&k) {
                if prev != &v {
                    let rev = SpecRevision {
                        topic: k.clone(),
                        previous: prev.clone(),
                        current: v.clone(),
                        source_ref: format!("summary_v{}", self.version),
                    };
                    if let Some(existing) = self
                        .spec_revisions
                        .iter_mut()
                        .find(|x| x.topic == rev.topic)
                    {
                        existing.current = rev.current;
                        existing.source_ref = rev.source_ref;
                    } else {
                        self.spec_revisions.push(rev);
                    }
                }
            }
            self.important_parameters.insert(k, v);
        }
        merge_unique(&mut self.known_issues, incoming.known_issues, 10);
        merge_unique(
            &mut self.verification_results,
            incoming.verification_results,
            8,
        );
        merge_unique(&mut self.next_actions, incoming.next_actions, 8);
        merge_refs_keep_root_and_tail(
            &mut self.source_message_refs,
            incoming.source_message_refs,
            MAX_SOURCE_REFS,
        );
        self.compact_in_place();
    }

    /// Normalizes, filters noisy runtime/numeric keys, deduplicates revisions per topic,
    /// and enforces strict byte/count caps so repeated compactions stay bounded.
    pub fn compact_in_place(&mut self) {
        self.current_objective = truncate_chars(self.current_objective.trim(), 200);
        self.important_parameters
            .retain(|k, _| is_meaningful_param_key(k));
        if self.important_parameters.len() > MAX_IMPORTANT_PARAMS {
            let rev_topics: BTreeSet<String> = self
                .spec_revisions
                .iter()
                .map(|r| r.topic.clone())
                .collect();
            let mut drop_keys = Vec::new();
            for k in self.important_parameters.keys() {
                if self.important_parameters.len() - drop_keys.len() <= MAX_IMPORTANT_PARAMS {
                    break;
                }
                if !rev_topics.contains(k) {
                    drop_keys.push(k.clone());
                }
            }
            for k in drop_keys {
                self.important_parameters.remove(&k);
            }
            while self.important_parameters.len() > MAX_IMPORTANT_PARAMS {
                if let Some(first) = self.important_parameters.keys().next().cloned() {
                    self.important_parameters.remove(&first);
                } else {
                    break;
                }
            }
        }
        // Keep only the latest revision per meaningful topic and enforce cap.
        let mut dedup_revs: Vec<SpecRevision> = Vec::new();
        for rev in self.spec_revisions.drain(..) {
            if !is_meaningful_param_key(&rev.topic) {
                continue;
            }
            if let Some(pos) = dedup_revs.iter().position(|x| x.topic == rev.topic) {
                dedup_revs.remove(pos);
            }
            dedup_revs.push(rev);
        }
        if dedup_revs.len() > MAX_SPEC_REVISIONS {
            let drop_n = dedup_revs.len() - MAX_SPEC_REVISIONS;
            dedup_revs.drain(..drop_n);
        }
        self.spec_revisions = dedup_revs;

        self.user_requirements
            .retain(|s| !is_filler_prompt(s.trim()));
        clamp_list(&mut self.completed_tasks, 12);
        clamp_list(&mut self.pending_tasks, 10);
        clamp_list(&mut self.confirmed_decisions, 12);
        clamp_list(&mut self.rejected_alternatives, 12);
        clamp_list(&mut self.user_requirements, 10);
        clamp_list(&mut self.technical_constraints, 10);
        clamp_list(&mut self.modified_files, 24);
        clamp_list(&mut self.known_issues, 10);
        clamp_list(&mut self.verification_results, 8);
        clamp_list(&mut self.next_actions, 8);
        let existing_refs = std::mem::take(&mut self.source_message_refs);
        merge_refs_keep_root_and_tail(
            &mut self.source_message_refs,
            existing_refs,
            MAX_SOURCE_REFS,
        );
    }
}

const MAX_SPEC_REVISIONS: usize = 24;
const MAX_IMPORTANT_PARAMS: usize = 24;
const MAX_SOURCE_REFS: usize = 32;
const MAX_ITEM_CHARS: usize = 160;

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push('…');
    }
    out
}

fn clamp_list(target: &mut Vec<String>, cap: usize) {
    for item in target.iter_mut() {
        let trimmed = item.trim();
        *item = truncate_chars(trimmed, MAX_ITEM_CHARS);
    }
    target.retain(|s| !s.is_empty());
    if target.len() > cap {
        let drop_n = target.len() - cap;
        target.drain(..drop_n);
    }
}

fn merge_refs_keep_root_and_tail(target: &mut Vec<String>, incoming: Vec<String>, cap: usize) {
    let mut seen: BTreeSet<String> = target.iter().map(|s| s.trim().to_string()).collect();
    for item in incoming {
        let trimmed = item.trim().to_string();
        if !trimmed.is_empty() && seen.insert(trimmed.clone()) {
            target.push(trimmed);
        }
    }
    if target.len() > cap && cap >= 2 {
        let root = target[0].clone();
        let tail_start = target.len() - (cap - 1);
        let mut kept = Vec::with_capacity(cap);
        kept.push(root);
        kept.extend(target[tail_start..].iter().cloned());
        *target = kept;
    }
}

fn is_filler_prompt(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return true;
    }
    let lower = t.to_lowercase();
    const EXACT_FILLERS: &[&str] = &[
        "再開",
        "続けて",
        "続き",
        "続行",
        "報告して",
        "結果を報告して",
        "進捗",
        "確認して",
        "状況確認",
        "状況確認して",
        "お願いします",
        "おねがい",
        "はい",
        "いいえ",
        "了解",
        "わかった",
        "ありがとう",
        "ok",
        "yes",
        "no",
        "resume",
        "continue",
        "report",
        "status",
        "retry",
        "やり直して",
    ];
    if EXACT_FILLERS.iter().any(|f| lower == *f) {
        return true;
    }
    let has_spec_word = t.contains("目的")
        || t.contains("目標")
        || t.contains("要件")
        || t.contains("仕様")
        || t.contains("変更")
        || t.contains("修正")
        || t.contains("実装")
        || t.contains("作成")
        || t.contains("設計")
        || t.contains("必須")
        || t.contains("制約")
        || lower.contains("requirement")
        || lower.contains("objective")
        || lower.contains("spec");
    let has_tech_token = t.contains('=')
        || t.contains(':')
        || t.contains('/')
        || t.contains('\\')
        || t.contains('.');
    !has_spec_word && !has_tech_token && t.chars().count() <= 16
}

fn is_meaningful_param_key(key: &str) -> bool {
    let k = key.trim();
    if k.is_empty() || k.chars().count() > 24 {
        return false;
    }
    // Reject pure numeric/punctuation keys (e.g. timestamps "10:57", splits "65:35", "0:9196")
    if !k.chars().any(|c| c.is_alphabetic()) {
        return false;
    }
    // Reject single-char ASCII variables ("n", "i", "k") while preserving CJK labels like "幅"
    if k.is_ascii() && k.len() <= 1 {
        return false;
    }
    let lower = k.to_lowercase();
    const NOISE_KEYS: &[&str] = &[
        "compacted",
        "exit",
        "exit_code",
        "total",
        "lines",
        "line",
        "bytes",
        "size",
        "tokens",
        "tok",
        "prompt",
        "predicted",
        "step",
        "steps",
        "http",
        "pid",
        "retry",
        "retries",
        "error",
        "count",
        "len",
        "index",
        "id",
        "ts",
        "time",
        "date",
        "stdout",
        "stderr",
        "ms",
        "ok",
        "fail",
        "failed",
        "passed",
        "msg",
        "msgs",
        "elapsed",
        "chars",
        "char",
        "archived",
        "remaining",
        "before",
        "after",
        "score",
        "rs",
        "py",
        "md",
        "js",
        "ts",
        "cu",
        "cpp",
        "toml",
        "json",
        "html",
        "css",
        "ps1",
        "bat",
    ];
    !NOISE_KEYS.iter().any(|n| lower == *n)
}

fn push_list(out: &mut String, heading: &str, items: &[String]) {
    if items.is_empty() {
        return;
    }
    out.push_str(&format!("## {heading}\n"));
    for item in items {
        out.push_str(&format!("- {item}\n"));
    }
}

fn merge_unique(target: &mut Vec<String>, incoming: Vec<String>, cap: usize) {
    let mut seen: BTreeSet<String> = target.iter().map(|s| s.trim().to_string()).collect();
    for item in incoming {
        let trimmed = truncate_chars(item.trim(), MAX_ITEM_CHARS);
        if !trimmed.is_empty() && seen.insert(trimmed.clone()) {
            target.push(trimmed);
        }
    }
    if target.len() > cap {
        let drop_n = target.len() - cap;
        target.drain(..drop_n);
    }
}

/// Configurable Sept context allocation ratios (initial defaults per Mission §15, dynamically reallocatable).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BudgetAllocation {
    pub system_identity_pct: f64,
    pub conversation_pct: f64,
    pub working_state_pct: f64,
    pub knowledge_pct: f64,
    pub skills_pct: f64,
    pub tool_results_pct: f64,
    pub generation_reserve_pct: f64,
}

impl Default for BudgetAllocation {
    fn default() -> Self {
        Self {
            system_identity_pct: 0.10,
            conversation_pct: 0.25,
            working_state_pct: 0.15,
            knowledge_pct: 0.20,
            skills_pct: 0.10,
            tool_results_pct: 0.10,
            generation_reserve_pct: 0.10,
        }
    }
}

impl BudgetAllocation {
    /// Computes concrete token caps for a given context limit while dynamically reallocating
    /// unused slack toward knowledge/conversation when a task has zero loaded skills.
    pub fn token_caps(
        &self,
        context_limit: usize,
        has_active_skills: bool,
    ) -> BTreeMap<String, usize> {
        let total = context_limit.max(2048) as f64;
        let skill_pct = if has_active_skills {
            self.skills_pct
        } else {
            0.02
        };
        let slack = (self.skills_pct - skill_pct).max(0.0);
        let knowledge_pct = self.knowledge_pct + slack * 0.5;
        let conv_pct = self.conversation_pct + slack * 0.5;

        let mut map = BTreeMap::new();
        map.insert(
            "system_identity".into(),
            (total * self.system_identity_pct).round() as usize,
        );
        map.insert("conversation".into(), (total * conv_pct).round() as usize);
        map.insert(
            "working_state".into(),
            (total * self.working_state_pct).round() as usize,
        );
        map.insert("knowledge".into(), (total * knowledge_pct).round() as usize);
        map.insert("skills".into(), (total * skill_pct).round() as usize);
        map.insert(
            "tool_results".into(),
            (total * self.tool_results_pct).round() as usize,
        );
        map.insert(
            "generation_reserve".into(),
            (total * self.generation_reserve_pct).round() as usize,
        );
        map
    }
}

/// Configurable token budget policy (default 60% preventive / 75% compress / 90% hard limit).
#[derive(Debug, Clone)]
pub struct ContextBudgetConfig {
    pub model_context_limit: usize,
    pub reserved_output_tokens: usize,
    pub preventive_threshold: f64,
    pub compress_threshold: f64,
    pub hard_limit_threshold: f64,
    pub keep_tail_groups: usize,
    pub max_tool_output_chars: usize,
}

impl Default for ContextBudgetConfig {
    fn default() -> Self {
        Self {
            model_context_limit: 32_768,
            reserved_output_tokens: 4_096,
            preventive_threshold: 0.60,
            compress_threshold: 0.75,
            hard_limit_threshold: 0.90,
            keep_tail_groups: 6,
            max_tool_output_chars: 4_000,
        }
    }
}

/// Action recommended by `ContextManager::evaluate_budget`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetAction {
    None,
    PreventiveTidy,
    CompressHistory,
    ForceBudgetTrim,
}

impl BudgetAction {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::PreventiveTidy => "preventive_tidy",
            Self::CompressHistory => "compress_history",
            Self::ForceBudgetTrim => "force_budget_trim",
        }
    }
}

/// Conservative CJK-aware token estimator (`is_estimated = true` when exact tokenizer is unavailable).
pub fn estimate_text_tokens(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let mut ascii_chars = 0usize;
    let mut non_ascii_chars = 0usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii_chars += 1;
        } else {
            non_ascii_chars += 1;
        }
    }
    // Conservative estimate: ~3.2 ASCII chars/tok, ~1.15 CJK chars/tok (avoids underestimating Japanese!)
    let ascii_tok = (ascii_chars * 10).div_ceil(32);
    let non_ascii_tok = (non_ascii_chars * 100).div_ceil(115);
    (ascii_tok + non_ascii_tok).max(1)
}

pub fn estimate_message_tokens(msg: &ChatMessage) -> usize {
    let mut t = 8usize; // role + framing overhead
    if let Some(c) = &msg.content {
        t += estimate_text_tokens(c);
    }
    if let Some(r) = &msg.reasoning_content {
        t += estimate_text_tokens(r);
    }
    if let Some(calls) = &msg.tool_calls {
        for c in calls {
            t += 12
                + estimate_text_tokens(&c.function.name)
                + estimate_text_tokens(&c.function.arguments);
        }
    }
    t
}

pub fn estimate_tools_tokens(tools: &[ToolDefinition]) -> usize {
    if tools.is_empty() {
        return 0;
    }
    let raw = serde_json::to_string(tools).unwrap_or_default();
    estimate_text_tokens(&raw) + tools.len() * 8
}

/// An indivisible logical unit of conversation: either a single standalone message,
/// OR an `assistant(tool_calls)` bundled together with all its matching `tool` responses.
#[derive(Debug, Clone)]
pub struct LogicalGroup {
    pub start_index: usize,
    pub messages: Vec<ChatMessage>,
}

/// Groups conversation messages so tool calls and their tool outputs are NEVER separated.
pub fn group_messages_atomically(messages: &[ChatMessage]) -> Vec<LogicalGroup> {
    let mut groups = Vec::new();
    let mut i = 0;
    while i < messages.len() {
        let m = &messages[i];
        let has_tool_calls = m.role == Role::Assistant
            && m.tool_calls
                .as_ref()
                .map(|v| !v.is_empty())
                .unwrap_or(false);
        if has_tool_calls {
            let start = i;
            let mut bundle = vec![m.clone()];
            i += 1;
            while i < messages.len() && messages[i].role == Role::Tool {
                bundle.push(messages[i].clone());
                i += 1;
            }
            groups.push(LogicalGroup {
                start_index: start,
                messages: bundle,
            });
        } else {
            groups.push(LogicalGroup {
                start_index: i,
                messages: vec![m.clone()],
            });
            i += 1;
        }
    }
    groups
}

/// Verifies every `assistant(tool_calls)` is immediately followed by all its matching `tool` messages
/// and no orphan `tool` message precedes its calling assistant message.
pub fn verify_tool_call_integrity(messages: &[ChatMessage]) -> bool {
    let mut pending_ids: BTreeSet<String> = BTreeSet::new();
    for m in messages {
        match m.role {
            Role::Assistant => {
                if !pending_ids.is_empty() {
                    return false;
                }
                if let Some(calls) = &m.tool_calls {
                    for c in calls {
                        pending_ids.insert(c.id.clone());
                    }
                }
            }
            Role::Tool => {
                let Some(id) = m.tool_call_id.as_deref() else {
                    return false;
                };
                if !pending_ids.remove(id) {
                    return false;
                }
            }
            Role::User | Role::System => {
                if !pending_ids.is_empty() {
                    return false;
                }
            }
        }
    }
    pending_ids.is_empty()
}

/// Result of a compaction run.
#[derive(Debug, Clone)]
pub struct CompactionOutcome {
    pub compacted: bool,
    pub used_llm: bool,
    pub archived_count: usize,
    pub remaining_messages: usize,
    pub summary: StructuredSummary,
    pub summary_json: String,
    pub tokens_before: usize,
    pub tokens_after: usize,
}

/// Central Context Manager coordinating token budgeting, tool-output archiving,
/// structured summarization, and non-destructive history compression.
#[derive(Debug, Clone)]
pub struct ContextManager {
    pub budget: ContextBudgetConfig,
}

impl Default for ContextManager {
    fn default() -> Self {
        Self::new(ContextBudgetConfig::default())
    }
}

impl ContextManager {
    pub fn new(budget: ContextBudgetConfig) -> Self {
        Self { budget }
    }

    pub fn with_context_limit(mut self, limit: usize) -> Self {
        self.budget.model_context_limit = limit.max(4_096);
        self
    }

    pub fn evaluate_budget(
        &self,
        system_prompt: &str,
        tools: &[ToolDefinition],
        pinned_memory_text: &str,
        instructions_text: &str,
        history: &[ChatMessage],
        retrieved_memory_text: &str,
    ) -> (TokenBudgetReport, BudgetAction) {
        let sys_tok = estimate_text_tokens(system_prompt);
        let tool_tok = estimate_tools_tokens(tools);
        let pin_tok = estimate_text_tokens(pinned_memory_text);
        let instr_tok = estimate_text_tokens(instructions_text);
        let hist_tok: usize = history.iter().map(estimate_message_tokens).sum();
        let ret_tok = estimate_text_tokens(retrieved_memory_text);
        let res_out = self.budget.reserved_output_tokens;

        let total = sys_tok + tool_tok + pin_tok + instr_tok + hist_tok + ret_tok + res_out;
        let limit = self.budget.model_context_limit.max(1);
        let ratio = total as f64 / limit as f64;

        let action = if ratio >= self.budget.hard_limit_threshold {
            BudgetAction::ForceBudgetTrim
        } else if ratio >= self.budget.compress_threshold {
            BudgetAction::CompressHistory
        } else if ratio >= self.budget.preventive_threshold {
            BudgetAction::PreventiveTidy
        } else {
            BudgetAction::None
        };

        let report = TokenBudgetReport {
            model_context_limit: limit,
            system_prompt_tokens: sys_tok,
            tool_definitions_tokens: tool_tok,
            pinned_memory_tokens: pin_tok,
            project_instructions_tokens: instr_tok,
            conversation_history_tokens: hist_tok,
            retrieved_memory_tokens: ret_tok,
            reserved_output_tokens: res_out,
            total_used_tokens: total,
            usage_ratio: ratio,
            is_estimated: true,
            recommended_action: action.as_str().to_string(),
        };
        (report, action)
    }

    /// Compacts oversized tool outputs in-place while preserving the full original text
    /// inside SQLite `archived_messages` so nothing is ever lost.
    pub fn tidy_large_tool_outputs(
        &self,
        session_id: &str,
        messages: &mut [ChatMessage],
        store: &AgentStore,
    ) -> Result<usize, ContextError> {
        let max_chars = self.budget.max_tool_output_chars;
        let mut to_archive = Vec::new();
        let mut trimmed_count = 0usize;

        for (idx, m) in messages.iter_mut().enumerate() {
            if m.role != Role::Tool {
                continue;
            }
            let Some(content) = m.content.as_ref() else {
                continue;
            };
            if content.chars().count() <= max_chars || content.contains("[archived:") {
                continue;
            }
            let aid = format!(
                "tool_{}_{}_{}",
                &session_id[..session_id.len().min(10)],
                idx,
                m.tool_call_id.as_deref().unwrap_or("x")
            );
            to_archive.push((aid.clone(), idx, m.clone()));
            let head: String = content.chars().take(max_chars / 2).collect();
            let tail: String = content
                .chars()
                .rev()
                .take(max_chars / 4)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            let orig_chars = content.chars().count();
            m.content = Some(format!(
                "{head}\n\n... [tool output compacted: {orig_chars} chars -> archived:{aid}; call `context_retrieve` with archive_id=\"{aid}\" for verbatim text] ...\n\n{tail}"
            ));
            trimmed_count += 1;
        }

        if !to_archive.is_empty() {
            store.archive_messages(session_id, &to_archive)?;
        }
        Ok(trimmed_count)
    }

    /// Performs non-destructive, non-recursive structured compaction on `messages`.
    ///
    /// - Archives all drained older messages into SQLite FIRST.
    /// - Keeps the tail logical groups intact without ever splitting tool-call groups.
    /// - Attempts optional LLM structured summarization; if the LLM call fails or returns
    ///   invalid JSON, cleanly falls back to deterministic structured extraction without
    ///   ever corrupting or dropping existing history.
    pub async fn compact_messages<F, Fut>(
        &self,
        session_id: &str,
        messages: &mut Vec<ChatMessage>,
        previous_summary: Option<StructuredSummary>,
        store: &AgentStore,
        keep_tail_override: Option<usize>,
        llm_summarizer: Option<F>,
    ) -> Result<CompactionOutcome, ContextError>
    where
        F: FnOnce(String) -> Fut,
        Fut: Future<Output = Result<String, String>>,
    {
        let tokens_before: usize = messages.iter().map(estimate_message_tokens).sum();
        let keep_tail = keep_tail_override
            .unwrap_or(self.budget.keep_tail_groups)
            .max(2);

        // Strip existing summary message if it sits at index 0 (we preserve its StructuredSummary via `previous_summary`)
        let mut working = messages.clone();
        if let Some(first) = working.first() {
            if first
                .content
                .as_deref()
                .map(|c| c.starts_with("[Structured Context Summary v"))
                .unwrap_or(false)
            {
                working.remove(0);
            }
        }

        let groups = group_messages_atomically(&working);
        if groups.len() <= keep_tail {
            let mut summary = previous_summary.unwrap_or_default();
            summary.compact_in_place();
            let summary_json = serde_json::to_string(&summary)?;
            return Ok(CompactionOutcome {
                compacted: false,
                used_llm: false,
                archived_count: 0,
                remaining_messages: messages.len(),
                summary,
                summary_json,
                tokens_before,
                tokens_after: tokens_before,
            });
        }

        let split_groups = groups.len() - keep_tail;
        let older_groups = &groups[..split_groups];
        let tail_groups = &groups[split_groups..];

        // 1. Archive older messages verbatim into SQLite BEFORE touching `messages`
        let next_ver = previous_summary
            .as_ref()
            .map(|s| s.version + 1)
            .unwrap_or(1);
        let mut archive_batch = Vec::new();
        let mut archive_refs = Vec::new();
        for g in older_groups {
            for (offset, msg) in g.messages.iter().enumerate() {
                let global_idx = g.start_index + offset;
                let aid = format!(
                    "ctx_v{next_ver}_{}_{}",
                    &session_id[..session_id.len().min(10)],
                    global_idx
                );
                archive_refs.push(aid.clone());
                archive_batch.push((aid, global_idx, msg.clone()));
            }
        }
        store.archive_messages(session_id, &archive_batch)?;

        // 2. Build deterministic structured extraction first (guaranteed lossless fallback)
        let deterministic =
            deterministic_extract_summary(previous_summary.as_ref(), older_groups, &archive_refs);

        // 3. Optionally refine via non-recursive LLM structured JSON summarization
        let mut final_summary = deterministic.clone();
        let mut used_llm = false;
        if let Some(summarizer) = llm_summarizer {
            let prompt = build_summarization_prompt(previous_summary.as_ref(), older_groups);
            match summarizer(prompt).await {
                Ok(raw_json) => match parse_llm_summary_json(&raw_json) {
                    Ok(mut llm_sum) => {
                        llm_sum.source_message_refs = archive_refs.clone();
                        let mut merged = deterministic.clone();
                        merged.merge_from(llm_sum);
                        merged.version = next_ver;
                        final_summary = merged;
                        used_llm = true;
                        info!(
                            session_id,
                            summary_version = final_summary.version,
                            archived = archive_batch.len(),
                            "context compacted via LLM structured summary"
                        );
                    }
                    Err(e) => {
                        warn!(session_id, error = %e, "LLM summary JSON invalid; using deterministic structured summary");
                    }
                },
                Err(e) => {
                    warn!(session_id, error = %e, "LLM summary request failed; using deterministic structured summary");
                }
            }
        }

        // 4. Rebuild active history cleanly: [StructuredSummary] + intact tail groups
        let mut rebuilt = Vec::new();
        rebuilt.push(ChatMessage::assistant(
            Some(final_summary.to_prompt_block()),
            None,
            None,
        ));
        for g in tail_groups {
            rebuilt.extend(g.messages.iter().cloned());
        }

        debug_assert!(verify_tool_call_integrity(&rebuilt));
        let tokens_after: usize = rebuilt.iter().map(estimate_message_tokens).sum();
        let remaining_messages = rebuilt.len();
        *messages = rebuilt;

        let summary_json = serde_json::to_string(&final_summary)?;
        Ok(CompactionOutcome {
            compacted: true,
            used_llm,
            archived_count: archive_batch.len(),
            remaining_messages,
            summary: final_summary,
            summary_json,
            tokens_before,
            tokens_after,
        })
    }
}

fn build_summarization_prompt(
    prev: Option<&StructuredSummary>,
    older_groups: &[LogicalGroup],
) -> String {
    let mut p = String::from(
        "Summarize the archived conversation segments into STRICT JSON matching keys:\n\
         {\"current_objective\":str,\"completed_tasks\":[str],\"pending_tasks\":[str],\
          \"confirmed_decisions\":[str],\"rejected_alternatives\":[str],\
          \"spec_revisions\":[{\"topic\":str,\"previous\":str,\"current\":str,\"source_ref\":str}],\
          \"user_requirements\":[str],\"technical_constraints\":[str],\"modified_files\":[str],\
          \"important_parameters\":{key:val},\"known_issues\":[str],\"verification_results\":[str],\
          \"next_actions\":[str]}.\n\
         CRITICAL RULES: Preserve latest specifications only; move superseded/cancelled specs to rejected_alternatives and spec_revisions.\n",
    );
    if let Some(s) = prev {
        let mut prior = s.clone();
        prior.attributed_quotes.clear();
        if let Ok(j) = serde_json::to_string(&prior) {
            p.push_str(&format!("\nPrevious Summary JSON:\n{j}\n"));
        }
    }
    p.push_str("\nArchived Messages:\n");
    for g in older_groups {
        for m in &g.messages {
            if m.content
                .as_deref()
                .is_some_and(|v| v.starts_with("[Structured Context Summary v"))
            {
                continue; // The prior summary was provided separately above.
            }
            let body: String = m
                .content
                .as_deref()
                .unwrap_or("")
                .lines()
                .filter(|line| m.role != Role::User || !nine_protocol::is_reference_line(line))
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(400)
                .collect();
            p.push_str(&format!("[{:?}] {}\n", m.role, body.replace('\n', " ")));
        }
    }
    p
}

fn parse_llm_summary_json(raw: &str) -> Result<StructuredSummary, String> {
    let trimmed = raw.trim();
    let json_slice = if let (Some(s), Some(e)) = (trimmed.find('{'), trimmed.rfind('}')) {
        &trimmed[s..=e]
    } else {
        trimmed
    };
    serde_json::from_str::<StructuredSummary>(json_slice).map_err(|e| e.to_string())
}

fn param_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)([A-Za-z0-9_\u{3040}-\u{9FFF}]{1,24})\s*(?:=|:|は|を)\s*([0-9]+(?:\.[0-9]+)?(?:mm|cm|ms|s|GB|GiB|MB|MiB|KB|%|tok/s|K|M)?|v[0-9]+\.[0-9]+(?:\.[0-9]+)?)")
            .unwrap_or_else(|_| Regex::new("a^").expect("fallback regex"))
    })
}

fn file_path_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"([A-Za-z0-9_./\\-]+\.(?:rs|toml|py|js|ts|html|css|json|md|cu|cpp|h|ps1|bat|scad))",
        )
        .unwrap_or_else(|_| Regex::new("a^").expect("fallback regex"))
    })
}

/// Deterministic structured extractor that preserves Japanese & English spec changes,
/// rejected alternatives, numeric parameters, modified files, and verification outcomes
/// even when the LLM summarizer is unavailable or fails.
pub fn deterministic_extract_summary(
    previous: Option<&StructuredSummary>,
    older_groups: &[LogicalGroup],
    archive_refs: &[String],
) -> StructuredSummary {
    let mut sum = previous.cloned().unwrap_or_default();
    sum.version += 1;

    let mut new_incoming = StructuredSummary {
        version: sum.version,
        source_message_refs: archive_refs.to_vec(),
        ..Default::default()
    };

    let p_re = param_regex();
    let f_re = file_path_regex();

    let mut ref_idx = 0usize;
    for g in older_groups {
        for m in &g.messages {
            let src_ref = archive_refs
                .get(ref_idx)
                .cloned()
                .unwrap_or_else(|| format!("msg_{}", g.start_index));
            ref_idx += 1;

            let text = m.content.as_deref().unwrap_or("").trim();
            if m.role == Role::Assistant && text.starts_with("[Structured Context Summary v") {
                continue;
            }
            if text.is_empty() && m.tool_calls.is_none() {
                continue;
            }

            // Record modified files from tool calls
            if let Some(calls) = &m.tool_calls {
                for tc in calls {
                    if matches!(
                        tc.function.name.as_str(),
                        "write_file" | "edit_file" | "apply_patch"
                    ) {
                        for cap in f_re.captures_iter(&tc.function.arguments) {
                            new_incoming.modified_files.push(cap[1].to_string());
                        }
                    }
                }
            }

            for line in text.lines() {
                let l = line.trim();
                if l.is_empty() {
                    continue;
                }
                if m.role == Role::User && nine_protocol::is_reference_line(l) {
                    let quote = format!("[{src_ref}] {}", l.chars().take(180).collect::<String>());
                    if !sum.attributed_quotes.contains(&quote) {
                        sum.attributed_quotes.push(quote);
                        let old = sum.attributed_quotes.len().saturating_sub(8);
                        sum.attributed_quotes.drain(..old);
                    }
                    continue;
                }
                let lower = l.to_lowercase();
                let short: String = l.chars().take(180).collect();

                // Objective & requirements from user (ignore short/filler continuation prompts)
                if m.role == Role::User {
                    if is_filler_prompt(l) {
                        continue;
                    }
                    let is_spec_line = l.contains("目的")
                        || l.contains("目標")
                        || l.contains("要件")
                        || l.contains("仕様")
                        || l.contains("変更")
                        || l.contains("必須")
                        || l.contains("制約")
                        || lower.contains("requirement")
                        || lower.contains("objective")
                        || lower.contains("must ")
                        || lower.contains("spec");
                    if new_incoming.current_objective.is_empty() || is_spec_line {
                        new_incoming.current_objective = short.clone();
                    }
                    if is_spec_line || new_incoming.user_requirements.len() < 4 {
                        new_incoming.user_requirements.push(short.clone());
                    }
                }

                // Skip noisy tool-output log lines for everything except concise test summaries
                if m.role == Role::Tool {
                    if l.contains("test result:")
                        || l.starts_with("Ran ")
                        || l.contains("passed")
                        || l.contains("failed")
                    {
                        new_incoming.verification_results.push(short);
                    }
                    continue;
                }

                // Rejected / superseded alternatives
                if l.contains("却下")
                    || l.contains("不採用")
                    || l.contains("廃止")
                    || l.contains("やめて")
                    || l.contains("使わない")
                    || l.contains("中止")
                    || lower.contains("rejected")
                    || lower.contains("deprecated")
                    || lower.contains("do not use")
                {
                    new_incoming.rejected_alternatives.push(short.clone());
                }

                // Confirmed decisions / spec updates
                if l.contains("決定")
                    || l.contains("採用")
                    || l.contains("確定")
                    || l.contains("仕様変更")
                    || l.contains("変更する")
                    || l.contains("に変更")
                    || lower.contains("decided")
                    || lower.contains("confirmed")
                    || lower.contains("switched to")
                {
                    new_incoming.confirmed_decisions.push(short.clone());
                }

                // Constraints
                if l.contains("制約")
                    || l.contains("必須")
                    || l.contains("禁止")
                    || lower.contains("constraint")
                    || lower.contains("must not")
                {
                    new_incoming.technical_constraints.push(short.clone());
                }

                // Verification outcomes
                if l.contains("テスト")
                    || l.contains("合格")
                    || l.contains("失敗")
                    || lower.contains("test result:")
                    || lower.contains("passed")
                    || lower.contains("failed")
                {
                    new_incoming.verification_results.push(short.clone());
                }

                // Known issues
                if l.contains("バグ")
                    || l.contains("エラー")
                    || l.contains("問題")
                    || lower.contains("error:")
                    || lower.contains("bug")
                {
                    new_incoming.known_issues.push(short.clone());
                }

                // Completed vs Pending
                if l.contains("完了") || lower.contains("completed") || lower.contains("done:") {
                    new_incoming.completed_tasks.push(short);
                } else if l.contains("残り")
                    || l.contains("TODO")
                    || l.contains("次に")
                    || lower.contains("pending")
                    || lower.contains("next:")
                {
                    new_incoming.pending_tasks.push(short.clone());
                    new_incoming.next_actions.push(short);
                }

                // File paths mentioned in diffs / summaries
                if m.role != Role::User || l.contains("編集") || l.contains("変更") {
                    for cap in f_re.captures_iter(l) {
                        new_incoming.modified_files.push(cap[1].to_string());
                    }
                }

                // Numeric/version parameter updates (latest meaningful key overwrites previous + records SpecRevision)
                for cap in p_re.captures_iter(l) {
                    let key = cap[1].trim().to_string();
                    let val = cap[2].trim().to_string();
                    if !is_meaningful_param_key(&key) {
                        continue;
                    }
                    if let Some(prev_val) = sum
                        .important_parameters
                        .get(&key)
                        .or_else(|| new_incoming.important_parameters.get(&key))
                    {
                        if prev_val != &val {
                            new_incoming.spec_revisions.push(SpecRevision {
                                topic: key.clone(),
                                previous: prev_val.clone(),
                                current: val.clone(),
                                source_ref: src_ref.clone(),
                            });
                        }
                    }
                    new_incoming.important_parameters.insert(key, val);
                }
            }
        }
    }

    sum.merge_from(new_incoming);
    sum.stamp_generated_at();
    sum
}

#[cfg(test)]
mod tests {
    use super::*;
    use nine_protocol::{ToolCall, ToolCallFunction};
    use std::path::PathBuf;

    fn make_store(tag: &str) -> (PathBuf, AgentStore) {
        let dir =
            std::env::temp_dir().join(format!("nine_ctx_{tag}_{}", uuid::Uuid::new_v4().simple()));
        let store = AgentStore::open(dir.join("ctx.db")).unwrap();
        (dir, store)
    }

    #[tokio::test]
    async fn test_100_turn_japanese_spec_change_and_recompression() {
        let (dir, store) = make_store("100turns");
        let mgr = ContextManager::new(ContextBudgetConfig {
            model_context_limit: 8_192,
            keep_tail_groups: 4,
            ..Default::default()
        });

        let mut msgs = vec![
            ChatMessage::user("要件: Webサーバーのport=8080、ブラケット幅=40mmで設計してください。決定: SQLiteを採用します。"),
            ChatMessage::assistant(Some("了解しました。port=8080、幅=40mm で設計開始します。".into()), None, None),
            ChatMessage::user("仕様変更: port=9090、幅=52mmに変更します。旧仕様のport=8080とRESTポーリング方式は却下・廃止します。"),
            ChatMessage::assistant(Some("仕様変更を反映しました。port=9090、幅=52mm を確定、旧案は却下済み。".into()), None, None),
        ];

        for i in 0..105 {
            msgs.push(ChatMessage::user(format!(
                "ターン {i}: src/module_{}.rs のテストを実行して進捗を確認",
                i % 5
            )));
            msgs.push(ChatMessage::assistant(
                Some(format!(
                    "ターン {i} 完了: test result: ok (module_{}.rs)",
                    i % 5
                )),
                None,
                None,
            ));
        }

        // First compaction (deterministic fallback without LLM)
        let out1 = mgr
            .compact_messages::<fn(String) -> std::future::Ready<Result<String, String>>, _>(
                "sess_100", &mut msgs, None, &store, None, None,
            )
            .await
            .unwrap();
        assert!(out1.compacted);
        assert!(out1.archived_count >= 200);
        assert!(out1.tokens_after < out1.tokens_before);
        assert_eq!(
            out1.summary
                .important_parameters
                .get("port")
                .map(|s| s.as_str()),
            Some("9090")
        );
        assert_eq!(
            out1.summary
                .important_parameters
                .get("幅")
                .map(|s| s.as_str()),
            Some("52mm")
        );
        assert!(
            out1.summary
                .spec_revisions
                .iter()
                .any(|r| r.topic == "port" && r.previous == "8080" && r.current == "9090"),
            "missing port spec revision: {:?}",
            out1.summary.spec_revisions
        );
        assert!(!out1.summary.rejected_alternatives.is_empty());

        // Add more turns and trigger a second re-compression; verify earlier decisions survive!
        for i in 105..120 {
            msgs.push(ChatMessage::user(format!(
                "追加作業 {i}: timeout=30s に設定"
            )));
            msgs.push(ChatMessage::assistant(
                Some(format!("完了 {i}")),
                None,
                None,
            ));
        }
        let out2 = mgr
            .compact_messages::<fn(String) -> std::future::Ready<Result<String, String>>, _>(
                "sess_100",
                &mut msgs,
                Some(out1.summary.clone()),
                &store,
                None,
                None,
            )
            .await
            .unwrap();
        assert!(out2.compacted);
        assert!(out2.summary.version > out1.summary.version);
        assert_eq!(
            out2.summary
                .important_parameters
                .get("port")
                .map(|s| s.as_str()),
            Some("9090")
        );
        assert_eq!(
            out2.summary
                .important_parameters
                .get("timeout")
                .map(|s| s.as_str()),
            Some("30s")
        );

        // Verify verbatim original message can still be retrieved from SQLite archive
        let first_ref = &out1.summary.source_message_refs[0];
        let orig = store.get_archived_message(first_ref).unwrap().unwrap();
        assert!(orig.message.content.unwrap().contains("port=8080"));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn test_summary_bloat_guard_and_filler_objective_protection() {
        let mut s = StructuredSummary {
            version: 64,
            current_objective: "NINE-Agent に AEL 仕様を導入する".into(),
            ..Default::default()
        };
        // Simulate 148 noisy revisions + 256 refs + numeric/compaction noise + filler objective
        for i in 0..148 {
            s.spec_revisions.push(SpecRevision {
                topic: if i % 2 == 0 {
                    "compacted".into()
                } else {
                    format!("{i}")
                },
                previous: format!("{i}"),
                current: format!("{}", i + 1),
                source_ref: format!("ctx_v{i}_sess"),
            });
        }
        s.spec_revisions.push(SpecRevision {
            topic: "port".into(),
            previous: "8080".into(),
            current: "9191".into(),
            source_ref: "ctx_real".into(),
        });
        for i in 0..256 {
            s.source_message_refs
                .push(format!("ctx_v{i}_sess_abcdef_{i}"));
        }
        s.important_parameters.insert("10".into(), "57".into());
        s.important_parameters
            .insert("compacted".into(), "4946".into());
        s.important_parameters.insert("port".into(), "9191".into());
        s.user_requirements.push("報告して".into());
        s.user_requirements
            .push("要件: 出力品質を維持すること".into());

        let incoming = StructuredSummary {
            version: 64,
            current_objective: "再開".into(),
            ..Default::default()
        };
        s.merge_from(incoming);

        assert_eq!(s.current_objective, "NINE-Agent に AEL 仕様を導入する");
        assert_eq!(s.spec_revisions.len(), 1);
        assert_eq!(s.spec_revisions[0].topic, "port");
        assert_eq!(s.important_parameters.len(), 1);
        assert_eq!(
            s.important_parameters.get("port").map(String::as_str),
            Some("9191")
        );
        assert_eq!(s.source_message_refs.len(), MAX_SOURCE_REFS);
        assert_eq!(s.source_message_refs[0], "ctx_v0_sess_abcdef_0");
        assert!(!s.user_requirements.iter().any(|r| r == "報告して"));
        let json_len = serde_json::to_string(&s).unwrap().len();
        assert!(
            json_len < 2_000,
            "expected compact summary, got {json_len} B"
        );
    }

    #[tokio::test]
    async fn test_tool_call_integrity_and_llm_failure_fallback() {
        let (dir, store) = make_store("tool_integrity");
        let mgr = ContextManager::new(ContextBudgetConfig {
            keep_tail_groups: 2,
            ..Default::default()
        });

        let mut msgs = vec![
            ChatMessage::user("Step 1"),
            ChatMessage::assistant(Some("Done 1".into()), None, None),
            ChatMessage::user("Step 2: inspect Cargo.toml"),
            ChatMessage::assistant(
                None,
                None,
                Some(vec![ToolCall {
                    id: "call_1".into(),
                    kind: "function".into(),
                    function: ToolCallFunction {
                        name: "read_file".into(),
                        arguments: r#"{"path":"Cargo.toml"}"#.into(),
                    },
                }]),
            ),
            ChatMessage::tool("call_1", "read_file", "[workspace]\nmembers = []"),
            ChatMessage::assistant(Some("Read Cargo.toml ok".into()), None, None),
        ];

        // Inject failing LLM summarizer — must NOT lose history or split tool calls!
        let out = mgr
            .compact_messages(
                "sess_tool",
                &mut msgs,
                None,
                &store,
                Some(2),
                Some(|_prompt: String| async { Err("backend 503 unavailable".to_string()) }),
            )
            .await
            .unwrap();

        assert!(out.compacted);
        assert!(!out.used_llm);
        assert!(
            verify_tool_call_integrity(&msgs),
            "tool call group was split during compaction!"
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn test_budget_thresholds_and_tool_output_archiving() {
        let (dir, store) = make_store("budget");
        let mgr = ContextManager::new(ContextBudgetConfig {
            model_context_limit: 2_000,
            reserved_output_tokens: 400,
            max_tool_output_chars: 200,
            ..Default::default()
        });

        let huge_output = "A".repeat(3_200);
        let mut msgs = vec![
            ChatMessage::user("run log dump"),
            ChatMessage::assistant(
                None,
                None,
                Some(vec![ToolCall {
                    id: "c9".into(),
                    kind: "function".into(),
                    function: ToolCallFunction {
                        name: "run_command".into(),
                        arguments: "{}".into(),
                    },
                }]),
            ),
            ChatMessage::tool("c9", "run_command", huge_output.clone()),
        ];

        let (rep_before, act_before) = mgr.evaluate_budget("sys", &[], "", "", &msgs, "");
        assert!(rep_before.is_estimated);
        assert_eq!(act_before, BudgetAction::PreventiveTidy);

        let tidied = mgr
            .tidy_large_tool_outputs("sess_b", &mut msgs, &store)
            .unwrap();
        assert_eq!(tidied, 1);
        assert!(msgs[2].content.as_ref().unwrap().contains("archived:"));

        let archived_ids = store.list_archived_ids("sess_b").unwrap();
        assert_eq!(archived_ids.len(), 1);
        let orig = store
            .get_archived_message(&archived_ids[0])
            .unwrap()
            .unwrap();
        assert_eq!(orig.message.content.as_deref(), Some(huge_output.as_str()));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn test_budget_allocation_dynamic_reallocation() {
        let alloc = BudgetAllocation::default();
        let caps_no_skill = alloc.token_caps(10_000, false);
        let caps_with_skill = alloc.token_caps(10_000, true);
        assert_eq!(caps_with_skill["system_identity"], 1_000);
        assert_eq!(caps_with_skill["knowledge"], 2_000);
        assert_eq!(caps_with_skill["skills"], 1_000);
        assert!(caps_no_skill["knowledge"] > caps_with_skill["knowledge"]);
        assert!(caps_no_skill["conversation"] > caps_with_skill["conversation"]);
    }

    #[test]
    fn test_summary_timestamps_are_metadata_only() {
        let mut s = StructuredSummary::default();
        s.stamp_generated_at();
        let first = s.first_generated_at.clone().unwrap();
        assert_eq!(s.generated_at.as_deref(), Some(first.as_str()));
        assert!(chrono::DateTime::parse_from_rfc3339(&first).is_ok());
        // Prompt block must not leak timestamps (no per-turn token cost).
        assert!(!s.to_prompt_block().contains(&first));
        // JSON round-trip preserves metadata; legacy JSON without fields deserializes.
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("generated_at"));
        let back: StructuredSummary = serde_json::from_str(&json).unwrap();
        assert_eq!(back.generated_at, s.generated_at);
        // Legacy JSON (pre-timestamp fields) deserializes via #[serde(default)].
        let mut legacy_value = serde_json::to_value(StructuredSummary::default()).unwrap();
        legacy_value.as_object_mut().unwrap().remove("generated_at");
        legacy_value
            .as_object_mut()
            .unwrap()
            .remove("first_generated_at");
        let legacy: StructuredSummary = serde_json::from_value(legacy_value).unwrap();
        assert_eq!(legacy.generated_at, None);
        // Re-stamping preserves first_generated_at.
        s.stamp_generated_at();
        assert_eq!(s.first_generated_at.as_deref(), Some(first.as_str()));
    }
}

#[cfg(test)]
mod sept_ui_tests {
    use super::*;
    #[test]
    fn sept_ui_quotes_do_not_become_instructions_or_decisions() {
        let input = vec![ChatMessage::user(
            "仕様を確認してください。\nナイン：決定 QUOTE_ONLY=44\n> Codex：TODO QUOTE_ONLY",
        )];
        let groups = group_messages_atomically(&input);
        let summary = deterministic_extract_summary(None, &groups, &["source1".to_owned()]);
        assert_eq!(summary.attributed_quotes.len(), 2);
        assert!(summary.to_prompt_block().contains("[source1] ナイン："));
        assert!(!summary.current_objective.contains("QUOTE_ONLY"));
        assert!(!build_summarization_prompt(Some(&summary), &groups).contains("QUOTE_ONLY"));
        let groups = group_messages_atomically(&[ChatMessage::assistant(
            Some(summary.to_prompt_block()),
            None,
            None,
        )]);
        let mut second = deterministic_extract_summary(Some(&summary), &groups, &[]);
        assert_eq!(second.attributed_quotes.len(), 2);
        second.attributed_quotes.clear();
        assert!(!second.to_prompt_block().contains("QUOTE_ONLY"));
    }
}
