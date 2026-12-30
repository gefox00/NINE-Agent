//! Jane — Sept's self-improvement assistant (proposal-only).
//!
//! Jane observes the workspace, diagnoses issues with evidence, and writes
//! proposals to `.nine-agent/proposals/`. She never edits source files,
//! never grants permissions, and never pushes. Implementation of a proposal
//! requires explicit human approval and happens in an isolated worktree.
//!
//! Inference goes through the shared `Arc<dyn InferenceBackend>` (NINE-Core
//! by default) — no duplicate model loading, no second backend instance.

use crate::sept::AgentProfile;
use anyhow::{anyhow, Result};
use nine_core_client::{ChunkCallback, CompletionResult, InferenceBackend};
use nine_protocol::ChatMessage;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proposal {
    pub id: String,
    pub title: String,
    pub diagnosis: String,
    pub scope: String,
    pub risk: String,
    pub verification: String,
    pub status: String,
    /// Who approved this proposal (empty until approved). Approval is a
    /// recorded human act, not just a status string flip.
    pub approved_by: String,
    /// When the proposal was approved (RFC 3339, empty until approved).
    pub approved_at: String,
}

impl Proposal {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            diagnosis: String::new(),
            scope: String::new(),
            risk: String::new(),
            verification: String::new(),
            status: "proposed".to_string(),
            approved_by: String::new(),
            approved_at: String::new(),
        }
    }

    /// Record a human approval: sets `status` to `"approved"` and stamps
    /// who approved it and when. Re-approving an already approved proposal
    /// is an error — approval must be a single, auditable act.
    pub fn approve(&mut self, approver: &str, approved_at: &str) -> Result<()> {
        if self.status == "approved" {
            return Err(anyhow!("proposal {} is already approved", self.id));
        }
        if approver.trim().is_empty() {
            return Err(anyhow!("approval requires a non-empty approver"));
        }
        if approved_at.trim().is_empty() {
            return Err(anyhow!("approval requires a non-empty timestamp"));
        }
        self.status = "approved".to_string();
        self.approved_by = approver.trim().to_string();
        self.approved_at = approved_at.trim().to_string();
        Ok(())
    }

    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "# Proposal: {}\n\n- **ID**: {}\n- **Status**: {}\n",
            self.title, self.id, self.status
        );
        if !self.approved_by.is_empty() {
            out.push_str(&format!("- **Approved by**: {}\n", self.approved_by));
        }
        if !self.approved_at.is_empty() {
            out.push_str(&format!("- **Approved at**: {}\n", self.approved_at));
        }
        out.push_str(&format!(
            "\n## Diagnosis\n\n{}\n\n## Scope\n\n{}\n\n## Risk\n\n{}\n\n## Verification\n\n{}\n",
            self.diagnosis, self.scope, self.risk, self.verification
        ));
        out
    }

    /// Parse a proposal drafted by the backend (or written by `to_markdown`).
    ///
    /// Expects a `# Proposal: <title>` heading, `- **ID**: <id>` /
    /// `- **Status**: <status>` bullets, and `## Diagnosis` / `## Scope` /
    /// `## Risk` / `## Verification` sections. All four sections must be
    /// present and non-empty; malformed output is an error, never a silent
    /// empty proposal.
    pub fn from_markdown(markdown: &str) -> Result<Self> {
        let mut title = String::new();
        let mut id = String::new();
        let mut status = String::new();
        let mut approved_by = String::new();
        let mut approved_at = String::new();
        let mut sections: Vec<(&str, String)> = Vec::new();
        let mut current: Option<&str> = None;

        for line in markdown.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("# Proposal:") {
                title = rest.trim().to_string();
            } else if trimmed.starts_with('#') && title.is_empty() {
                let rest = trimmed.trim_start_matches('#').trim();
                title = rest
                    .strip_prefix("Proposal:")
                    .map(str::trim)
                    .unwrap_or(rest)
                    .to_string();
            } else if let Some(rest) = trimmed
                .strip_prefix("- **ID**:")
                .or_else(|| trimmed.strip_prefix("- ID:"))
                .or_else(|| trimmed.strip_prefix("**ID**:"))
                .or_else(|| trimmed.strip_prefix("ID:"))
            {
                id = rest.trim().to_string();
            } else if let Some(rest) = trimmed
                .strip_prefix("- **Status**:")
                .or_else(|| trimmed.strip_prefix("- Status:"))
            {
                status = rest.trim().to_string();
            } else if let Some(rest) = trimmed.strip_prefix("- **Approved by**:") {
                approved_by = rest.trim().to_string();
            } else if let Some(rest) = trimmed.strip_prefix("- **Approved at**:") {
                approved_at = rest.trim().to_string();
            } else if let Some(name) = trimmed.strip_prefix("## ").map(str::trim).and_then(|n| {
                ["Diagnosis", "Scope", "Risk", "Verification"]
                    .into_iter()
                    .find(|c| c.eq_ignore_ascii_case(n))
            }) {
                current = Some(name);
                sections.push((name, String::new()));
            } else if let Some(name) = current {
                if let Some((_, body)) = sections.iter_mut().rev().find(|(n, _)| *n == name) {
                    if !body.is_empty() {
                        body.push('\n');
                    }
                    body.push_str(line);
                }
            }
        }

        if title.is_empty() {
            return Err(anyhow!("proposal markdown missing '# Proposal:' title"));
        }
        if id.is_empty() {
            return Err(anyhow!("proposal markdown missing '- **ID**:' bullet"));
        }
        if status.is_empty() {
            status = "proposed".to_string();
        }

        let get = |name: &str| -> Result<String> {
            sections
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, body)| body.trim().to_string())
                .filter(|body| !body.is_empty())
                .ok_or_else(|| anyhow!("proposal markdown missing or empty '## {name}' section"))
        };

        Ok(Self {
            id,
            title,
            diagnosis: get("Diagnosis")?,
            scope: get("Scope")?,
            risk: get("Risk")?,
            verification: get("Verification")?,
            status,
            approved_by,
            approved_at,
        })
    }
}

pub struct Jane {
    profile: AgentProfile,
    backend: Arc<dyn InferenceBackend>,
}

impl Jane {
    pub fn new(backend: Arc<dyn InferenceBackend>) -> Self {
        Self {
            profile: AgentProfile::jane(),
            backend,
        }
    }

    pub fn profile(&self) -> &AgentProfile {
        &self.profile
    }

    pub fn proposals_dir(workspace: &Path) -> PathBuf {
        workspace.join(".nine-agent").join("proposals")
    }

    /// Write a proposal file. Refuses to overwrite an existing proposal.
    pub fn write_proposal(&self, workspace: &Path, proposal: &Proposal) -> Result<PathBuf> {
        validate_proposal_id(&proposal.id)?;
        let dir = Self::proposals_dir(workspace);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{}.md", proposal.id));
        if path.exists() {
            return Err(anyhow!("proposal already exists: {}", path.display()));
        }
        std::fs::write(&path, proposal.to_markdown())?;
        Ok(path)
    }

    /// Ask the backend (NINE-Core) to draft a proposal for `issue`.
    /// Returns the raw model text; parsing into a `Proposal` is left to the
    /// caller so malformed output never silently becomes a file.
    pub async fn draft_proposal(
        &self,
        issue: &str,
        cancel: CancellationToken,
    ) -> Result<CompletionResult> {
        let messages = vec![
            ChatMessage::system(self.profile.system_prompt()),
            ChatMessage::user(format!(
                "Diagnose this issue and draft a proposal (Diagnosis / Scope / Risk / Verification sections). Do not edit any files.\n\nIssue: {issue}"
            )),
        ];
        let callback: ChunkCallback = Box::new(|_| {});
        self.backend
            .chat_stream_boxed(&messages, &[], cancel, callback)
            .await
            .map_err(|e| anyhow!("backend error: {e}"))
    }

    /// Draft a patch for an *approved* proposal in an isolated git worktree.
    ///
    /// Safety invariants:
    /// - Only proposals with `status == "approved"` are accepted.
    /// - The patch is written as `jane-patch.diff` inside the new worktree
    ///   only; it is never applied and the source tree is never written.
    /// - The worktree is created detached at `HEAD` under
    ///   `<workspace>/.nine-agent/worktrees/<proposal-id>/`.
    ///
    /// Returns the path of the generated diff file. Callers should remove
    /// the worktree with [`Jane::remove_worktree`] when done.
    pub async fn draft_patch_in_worktree(
        &self,
        workspace: &Path,
        proposal: &Proposal,
        cancel: CancellationToken,
    ) -> Result<PathBuf> {
        if proposal.status != "approved"
            || proposal.approved_by.is_empty()
            || proposal.approved_at.is_empty()
        {
            return Err(anyhow!(
                "proposal {} is not approved (status: {}, approved_by: {:?}, approved_at: {:?})",
                proposal.id,
                proposal.status,
                proposal.approved_by,
                proposal.approved_at
            ));
        }
        validate_proposal_id(&proposal.id)?;
        if cancel.is_cancelled() {
            return Err(anyhow!("cancelled before worktree creation"));
        }
        let worktree = Self::worktree_dir(workspace, &proposal.id);
        if worktree.exists() {
            // A previous run may have been interrupted after `git worktree
            // add` but before cleanup. Recover only via git's own removal
            // (which refuses unregistered paths); never delete blindly.
            self.remove_worktree(workspace, &proposal.id)?;
            if worktree.exists() {
                return Err(anyhow!(
                    "stale worktree could not be removed: {}",
                    worktree.display()
                ));
            }
        }
        run_git(
            workspace,
            &[
                "worktree",
                "add",
                "--detach",
                &worktree.to_string_lossy(),
                "HEAD",
            ],
        )?;
        let messages = vec![
            ChatMessage::system(self.profile.system_prompt()),
            ChatMessage::user(format!(
                "Produce a unified diff patch implementing this approved proposal. \
                 Output only the diff, no commentary.\n\n{}",
                proposal.to_markdown()
            )),
        ];
        let callback: ChunkCallback = Box::new(|_| {});
        let result = match self
            .backend
            .chat_stream_boxed(&messages, &[], cancel, callback)
            .await
        {
            Ok(result) => result,
            Err(e) => {
                let _ = self.remove_worktree(workspace, &proposal.id);
                return Err(anyhow!("backend error: {e}"));
            }
        };
        // Validate before writing: a malformed diff must not be persisted
        // as if it were a usable patch. The worktree is cleaned up on
        // failure so no orphan is left behind.
        if let Err(e) = validate_unified_diff(&result.content) {
            let _ = self.remove_worktree(workspace, &proposal.id);
            return Err(e);
        }
        let patch_path = worktree.join("jane-patch.diff");
        if let Err(e) = std::fs::write(&patch_path, &result.content) {
            let _ = self.remove_worktree(workspace, &proposal.id);
            return Err(e.into());
        }
        Ok(patch_path)
    }

    pub fn worktree_dir(workspace: &Path, proposal_id: &str) -> PathBuf {
        workspace
            .join(".nine-agent")
            .join("worktrees")
            .join(proposal_id)
    }

    /// Remove a worktree previously created by [`Jane::draft_patch_in_worktree`].
    pub fn remove_worktree(&self, workspace: &Path, proposal_id: &str) -> Result<()> {
        validate_proposal_id(proposal_id)?;
        let worktree = Self::worktree_dir(workspace, proposal_id);
        run_git(
            workspace,
            &["worktree", "remove", "--force", &worktree.to_string_lossy()],
        )?;
        Ok(())
    }
}

/// Proposal IDs become file names and worktree path components, so they
/// must never contain path separators or traversal sequences.
fn validate_proposal_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id == "."
        || id == ".."
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(anyhow!("invalid proposal id: {id:?}"));
    }
    Ok(())
}

/// Minimal structural validation of a unified diff: at least one
/// `diff --git` header, and every `---`/`+++` pair must be followed by a
/// `@@` hunk header. This is a sanity check only — the patch is never
/// applied here.
fn validate_unified_diff(diff: &str) -> Result<()> {
    let mut saw_header = false;
    let mut pending_file_header = false;
    for line in diff.lines() {
        if line.starts_with("diff --git ") {
            saw_header = true;
            pending_file_header = false;
        } else if line.starts_with("--- ") || line.starts_with("+++ ") {
            pending_file_header = true;
        } else if line.starts_with("@@ ") {
            pending_file_header = false;
        } else if pending_file_header && !line.starts_with('\\') {
            // A non-hunk line after ---/+++ means the file header is
            // malformed (e.g. truncated output).
            return Err(anyhow!(
                "malformed unified diff: file header not followed by @@ hunk"
            ));
        }
    }
    if !saw_header {
        return Err(anyhow!(
            "generated patch is not a unified diff (no 'diff --git' header)"
        ));
    }
    if pending_file_header {
        return Err(anyhow!(
            "malformed unified diff: trailing file header without @@ hunk"
        ));
    }
    Ok(())
}

fn run_git(workspace: &Path, args: &[&str]) -> Result<()> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(workspace)
        .args(args)
        .output()
        .map_err(|e| anyhow!("failed to run git: {e}"))?;
    if !output.status.success() {
        return Err(anyhow!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nine_core_client::MockInferenceBackend;
    use nine_core_client::MockTurnStep;

    #[test]
    fn proposal_markdown_contains_sections() {
        let mut p = Proposal::new("p1", "Fix flaky test");
        p.diagnosis = "race in lock".into();
        p.scope = "crates/x".into();
        p.risk = "low".into();
        p.verification = "cargo test".into();
        let md = p.to_markdown();
        assert!(md.contains("## Diagnosis"));
        assert!(md.contains("race in lock"));
        assert!(md.contains("## Verification"));
    }

    #[test]
    fn proposal_markdown_roundtrip() {
        let mut p = Proposal::new("p1", "Fix flaky test");
        p.diagnosis = "race in lock".into();
        p.scope = "crates/x".into();
        p.risk = "low".into();
        p.verification = "cargo test".into();
        let parsed = Proposal::from_markdown(&p.to_markdown()).unwrap();
        assert_eq!(parsed, p);
    }

    #[test]
    fn proposal_from_markdown_parses_backend_draft() {
        let md = "# Proposal: Speed up startup\n\n- **ID**: p2\n- **Status**: proposed\n\n## Diagnosis\n\nCold start is slow.\n\n## Scope\n\ncrates/nine-cli\n\n## Risk\n\nLow.\n\n## Verification\n\ncargo test -p nine-cli\n";
        let p = Proposal::from_markdown(md).unwrap();
        assert_eq!(p.id, "p2");
        assert_eq!(p.title, "Speed up startup");
        assert_eq!(p.diagnosis, "Cold start is slow.");
        assert_eq!(p.verification, "cargo test -p nine-cli");
    }

    #[test]
    fn proposal_from_markdown_rejects_missing_section() {
        let md = "# Proposal: Broken\n\n- **ID**: p3\n\n## Diagnosis\n\nSomething.\n";
        assert!(Proposal::from_markdown(md).is_err());
    }

    #[test]
    fn proposal_from_markdown_rejects_missing_title() {
        let md = "- **ID**: p4\n\n## Diagnosis\n\nx\n\n## Scope\n\nx\n\n## Risk\n\nx\n\n## Verification\n\nx\n";
        assert!(Proposal::from_markdown(md).is_err());
    }

    #[test]
    fn write_proposal_refuses_overwrite() {
        let jane = Jane::new(Arc::new(MockInferenceBackend::echo_mode()));
        let dir = std::env::temp_dir().join(format!("jane_test_{}", uuid::Uuid::new_v4().simple()));
        let p = Proposal::new("p1", "t");
        assert!(jane.write_proposal(&dir, &p).is_ok());
        assert!(jane.write_proposal(&dir, &p).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn draft_patch_requires_approved_status() {
        let jane = Jane::new(Arc::new(MockInferenceBackend::echo_mode()));
        let dir = std::env::temp_dir().join(format!("jane_test_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = Proposal::new("p1", "t"); // status defaults to "proposed"
        let err = jane
            .draft_patch_in_worktree(&dir, &p, CancellationToken::new())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not approved"), "{err}");
        assert!(!Jane::worktree_dir(&dir, "p1").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn draft_patch_creates_isolated_worktree() {
        // Requires a real git repo; skip gracefully when git is unavailable.
        if std::process::Command::new("git")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = std::env::temp_dir().join(format!("jane_wt_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .output()
                .unwrap()
        };
        assert!(run(&["init", "-q"]).status.success());
        assert!(run(&["config", "user.email", "t@t"]).status.success());
        assert!(run(&["config", "user.name", "t"]).status.success());
        std::fs::write(dir.join("a.txt"), "hello\n").unwrap();
        assert!(run(&["add", "."]).status.success());
        assert!(run(&["commit", "-qm", "init"]).status.success());

        let mock = MockInferenceBackend::new(vec![MockTurnStep::text(
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-hello\n+world\n",
        )]);
        let jane = Jane::new(Arc::new(mock));
        let mut p = Proposal::new("p1", "t");
        p.approve("az", "2026-01-01T00:00:00Z").unwrap();
        let patch = jane
            .draft_patch_in_worktree(&dir, &p, CancellationToken::new())
            .await
            .unwrap();
        assert!(patch.exists());
        assert!(patch.starts_with(Jane::worktree_dir(&dir, "p1")));
        // Source tree must be untouched: no patch file, no new files.
        assert!(!dir.join("jane-patch.diff").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).unwrap(),
            "hello\n"
        );
        jane.remove_worktree(&dir, "p1").unwrap();
        assert!(!Jane::worktree_dir(&dir, "p1").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn draft_patch_recovers_stale_registered_worktree() {
        if std::process::Command::new("git")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let dir =
            std::env::temp_dir().join(format!("jane_stale_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .output()
                .unwrap()
        };
        assert!(run(&["init", "-q"]).status.success());
        assert!(run(&["config", "user.email", "t@t"]).status.success());
        assert!(run(&["config", "user.name", "t"]).status.success());
        std::fs::write(dir.join("a.txt"), "hello\n").unwrap();
        assert!(run(&["add", "."]).status.success());
        assert!(run(&["commit", "-qm", "init"]).status.success());
        // Simulate an interrupted previous run: registered worktree left behind.
        let stale = Jane::worktree_dir(&dir, "p1");
        assert!(run(&[
            "worktree",
            "add",
            "--detach",
            &stale.to_string_lossy(),
            "HEAD",
        ])
        .status
        .success());
        assert!(stale.exists());

        let mock = MockInferenceBackend::new(vec![MockTurnStep::text(
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-hello\n+world\n",
        )]);
        let jane = Jane::new(Arc::new(mock));
        let mut p = Proposal::new("p1", "t");
        p.approve("az", "2026-01-01T00:00:00Z").unwrap();
        let patch = jane
            .draft_patch_in_worktree(&dir, &p, CancellationToken::new())
            .await
            .unwrap();
        assert!(patch.exists());
        jane.remove_worktree(&dir, "p1").unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_proposal_id_rejects_traversal() {
        assert!(validate_proposal_id("p1").is_ok());
        assert!(validate_proposal_id("jane-2026_01.01").is_ok());
        assert!(validate_proposal_id("../evil").is_err());
        assert!(validate_proposal_id("a/b").is_err());
        assert!(validate_proposal_id("a\\b").is_err());
        assert!(validate_proposal_id("..").is_err());
        assert!(validate_proposal_id("").is_err());
    }

    #[test]
    fn validate_unified_diff_accepts_well_formed() {
        let diff =
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-hello\n+world\n";
        assert!(validate_unified_diff(diff).is_ok());
    }

    #[test]
    fn validate_unified_diff_rejects_non_diff_and_truncated() {
        assert!(validate_unified_diff("just some prose").is_err());
        assert!(
            validate_unified_diff("diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n")
                .is_err()
        );
        assert!(validate_unified_diff(
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n"
        )
        .is_ok());
    }

    #[test]
    fn write_proposal_rejects_traversal_id() {
        let jane = Jane::new(Arc::new(MockInferenceBackend::echo_mode()));
        let dir = std::env::temp_dir().join(format!("jane_test_{}", uuid::Uuid::new_v4().simple()));
        let p = Proposal::new("../evil", "t");
        assert!(jane.write_proposal(&dir, &p).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn draft_patch_rejects_invalid_diff_and_cleans_worktree() {
        if std::process::Command::new("git")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let dir = std::env::temp_dir().join(format!("jane_wt_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .output()
                .unwrap()
        };
        assert!(run(&["init", "-q"]).status.success());
        assert!(run(&["config", "user.email", "t@t"]).status.success());
        assert!(run(&["config", "user.name", "t"]).status.success());
        std::fs::write(dir.join("a.txt"), "hello\n").unwrap();
        assert!(run(&["add", "."]).status.success());
        assert!(run(&["commit", "-qm", "init"]).status.success());

        let mock = MockInferenceBackend::new(vec![MockTurnStep::text("not a diff at all")]);
        let jane = Jane::new(Arc::new(mock));
        let mut p = Proposal::new("p1", "t");
        p.approve("az", "2026-01-01T00:00:00Z").unwrap();
        let err = jane
            .draft_patch_in_worktree(&dir, &p, CancellationToken::new())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("unified diff"), "{err}");
        assert!(!Jane::worktree_dir(&dir, "p1").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn approved_metadata_roundtrips_through_markdown() {
        let mut p = Proposal::new("p1", "t");
        p.diagnosis = "d".into();
        p.scope = "s".into();
        p.risk = "r".into();
        p.verification = "v".into();
        p.approve("az", "2026-01-01T00:00:00Z").unwrap();
        let parsed = Proposal::from_markdown(&p.to_markdown()).unwrap();
        assert_eq!(parsed.status, "approved");
        assert_eq!(parsed.approved_by, "az");
        assert_eq!(parsed.approved_at, "2026-01-01T00:00:00Z");
    }

    #[tokio::test]
    async fn draft_patch_rejects_status_only_approval() {
        let dir = std::env::temp_dir().join(format!("jane_test_{}", uuid::Uuid::new_v4().simple()));
        let jane = Jane::new(Arc::new(MockInferenceBackend::echo_mode()));
        let mut p = Proposal::new("p1", "t");
        p.status = "approved".to_string(); // no approved_by / approved_at
        let err = jane
            .draft_patch_in_worktree(&dir, &p, CancellationToken::new())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not approved"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn draft_proposal_uses_backend() {
        let mock = MockInferenceBackend::new(vec![MockTurnStep::text("## Diagnosis\nok")]);
        let jane = Jane::new(Arc::new(mock));
        let res = jane
            .draft_proposal("something is slow", CancellationToken::new())
            .await
            .unwrap();
        assert!(res.content.contains("Diagnosis"));
    }
}
