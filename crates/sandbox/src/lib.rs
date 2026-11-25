//! Security, permission policies, audit logging, environment hygiene, and Git Worktree isolation.
//!
//! Git worktree isolation and environment scrubbing follow defensive patterns verified in
//! OpenAI Codex (`codex-rs/worktree/src/git.rs`, commit `ebd0765`).

use chrono::{DateTime, Utc};
use orchestra_events::AgentKind;
use orchestra_executor::background_command;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use thiserror::Error;
use uuid::Uuid;

const DISABLED_HOOKS_PATH: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

/// Git environment variables scrubbed so untrusted env cannot redirect repository operations.
const SCRUBBED_GIT_ENV_VARS: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
];

#[derive(Debug, Error)]
pub enum SandboxError {
    #[error("git command failed: {0}")]
    GitFailed(String),

    #[error("worktree error: {0}")]
    Worktree(String),

    #[error("permission denied: {0}")]
    PermissionDenied(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Decision produced by `PolicyEngine` (modeled after `codex-execpolicy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyDecision {
    Allow,
    Prompt,
    Deny,
}

/// Declarative rule matching command prefixes or dangerous substrings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandPolicyRule {
    pub name: String,
    pub pattern: String,
    pub decision: PolicyDecision,
    pub reason: String,
}

/// Evaluation outcome returned by `PolicyEngine`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyEvaluation {
    pub decision: PolicyDecision,
    pub matched_rule: Option<String>,
    pub reason: String,
}

/// Central permission and command policy engine protecting all external agent adapters.
#[derive(Debug, Clone)]
pub struct PolicyEngine {
    rules: Vec<CommandPolicyRule>,
    protected_path_fragments: Vec<String>,
}

impl Default for PolicyEngine {
    fn default() -> Self {
        Self {
            rules: vec![
                CommandPolicyRule {
                    name: "deny_root_rm".to_string(),
                    pattern: "rm -rf /".to_string(),
                    decision: PolicyDecision::Deny,
                    reason: "recursive deletion of root filesystem is forbidden".to_string(),
                },
                CommandPolicyRule {
                    name: "deny_format_disk".to_string(),
                    pattern: "mkfs.".to_string(),
                    decision: PolicyDecision::Deny,
                    reason: "filesystem formatting commands are forbidden".to_string(),
                },
                CommandPolicyRule {
                    name: "prompt_git_force_push".to_string(),
                    pattern: "git push --force".to_string(),
                    decision: PolicyDecision::Prompt,
                    reason: "force-pushing rewrites remote Git history and requires explicit user confirmation".to_string(),
                },
                CommandPolicyRule {
                    name: "prompt_git_hard_reset".to_string(),
                    pattern: "git reset --hard".to_string(),
                    decision: PolicyDecision::Prompt,
                    reason: "hard reset discards uncommitted changes and requires confirmation".to_string(),
                },
                CommandPolicyRule {
                    name: "allow_cargo_read".to_string(),
                    pattern: "cargo test".to_string(),
                    decision: PolicyDecision::Allow,
                    reason: "standard test verification command".to_string(),
                },
                CommandPolicyRule {
                    name: "allow_cargo_check".to_string(),
                    pattern: "cargo check".to_string(),
                    decision: PolicyDecision::Allow,
                    reason: "standard compilation check command".to_string(),
                },
            ],
            protected_path_fragments: vec![
                "/.codex/".to_string(),
                "/.claude/".to_string(),
                "/.gemini/".to_string(),
                "/.ssh/".to_string(),
                "/.aws/".to_string(),
                "/.env".to_string(),
                ".local.".to_string(),
            ],
        }
    }
}

impl PolicyEngine {
    pub fn with_rule(mut self, rule: CommandPolicyRule) -> Self {
        self.rules.push(rule);
        self
    }

    /// Evaluate a shell command string against configured rules (Deny > Prompt > Allow).
    pub fn evaluate_command(&self, command: &str) -> PolicyEvaluation {
        let lower = command.trim().to_ascii_lowercase();

        for rule in self.rules.iter().filter(|r| r.decision == PolicyDecision::Deny) {
            if lower.contains(&rule.pattern.to_ascii_lowercase()) {
                return PolicyEvaluation {
                    decision: PolicyDecision::Deny,
                    matched_rule: Some(rule.name.clone()),
                    reason: rule.reason.clone(),
                };
            }
        }

        for rule in self
            .rules
            .iter()
            .filter(|r| r.decision == PolicyDecision::Prompt)
        {
            if lower.contains(&rule.pattern.to_ascii_lowercase()) {
                return PolicyEvaluation {
                    decision: PolicyDecision::Prompt,
                    matched_rule: Some(rule.name.clone()),
                    reason: rule.reason.clone(),
                };
            }
        }

        for rule in self.rules.iter().filter(|r| r.decision == PolicyDecision::Allow) {
            if lower.starts_with(&rule.pattern.to_ascii_lowercase()) {
                return PolicyEvaluation {
                    decision: PolicyDecision::Allow,
                    matched_rule: Some(rule.name.clone()),
                    reason: rule.reason.clone(),
                };
            }
        }

        PolicyEvaluation {
            decision: PolicyDecision::Allow,
            matched_rule: None,
            reason: "no restrictive rule matched".to_string(),
        }
    }

    /// Enforce workspace boundary and protect credential directories from external agents.
    pub fn evaluate_path(&self, workspace_root: &Path, candidate: &Path) -> PolicyEvaluation {
        let normalized = candidate.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
        for frag in &self.protected_path_fragments {
            if normalized.contains(frag) || normalized.ends_with(frag.trim_end_matches('/')) {
                return PolicyEvaluation {
                    decision: PolicyDecision::Deny,
                    matched_rule: Some("protected_credential_path".to_string()),
                    reason: format!("access to protected credential path fragment '{frag}' is denied"),
                };
            }
        }

        let resolved_root = fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
        let resolved_cand = if candidate.is_absolute() {
            fs::canonicalize(candidate).unwrap_or_else(|_| candidate.to_path_buf())
        } else {
            fs::canonicalize(workspace_root.join(candidate))
                .unwrap_or_else(|_| resolved_root.join(candidate))
        };

        if !resolved_cand.starts_with(&resolved_root) {
            return PolicyEvaluation {
                decision: PolicyDecision::Prompt,
                matched_rule: Some("outside_workspace".to_string()),
                reason: format!(
                    "path '{}' is outside workspace root '{}'",
                    resolved_cand.display(),
                    resolved_root.display()
                ),
            };
        }

        PolicyEvaluation {
            decision: PolicyDecision::Allow,
            matched_rule: None,
            reason: "path is within workspace root".to_string(),
        }
    }
}

/// Strips sensitive or hazardous inherited variables before spawning external CLI subprocesses.
#[derive(Debug, Clone)]
pub struct EnvironmentSanitizer {
    strip_keys: Vec<String>,
}

impl Default for EnvironmentSanitizer {
    fn default() -> Self {
        Self {
            strip_keys: vec![
                "AWS_SECRET_ACCESS_KEY".to_string(),
                "AWS_SESSION_TOKEN".to_string(),
                "GITHUB_TOKEN".to_string(),
                "GH_TOKEN".to_string(),
                "NPM_TOKEN".to_string(),
                "CARGO_REGISTRY_TOKEN".to_string(),
            ],
        }
    }
}

impl EnvironmentSanitizer {
    pub fn env_remove_list(&self) -> Vec<String> {
        self.strip_keys.clone()
    }

    pub fn sanitize_map(&self, env: &HashMap<String, String>) -> HashMap<String, String> {
        env.iter()
            .filter(|(k, _)| {
                !self
                    .strip_keys
                    .iter()
                    .any(|strip| strip.eq_ignore_ascii_case(k))
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }
}

/// Structured audit entry for every sensitive sandbox/policy/worktree action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: Uuid,
    pub timestamp: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentKind>,
    pub operation: String,
    pub target: String,
    pub decision: PolicyDecision,
    pub details: String,
}

/// Append-only audit log with optional JSONL file sink.
#[derive(Debug, Default)]
pub struct AuditLog {
    entries: Vec<AuditEntry>,
    file_path: Option<PathBuf>,
}

impl AuditLog {
    pub fn in_memory() -> Self {
        Self::default()
    }

    pub fn with_file(path: PathBuf) -> Result<Self, SandboxError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        Ok(Self {
            entries: Vec::new(),
            file_path: Some(path),
        })
    }

    pub fn record(
        &mut self,
        agent: Option<AgentKind>,
        operation: impl Into<String>,
        target: impl Into<String>,
        decision: PolicyDecision,
        details: impl Into<String>,
    ) -> Result<AuditEntry, SandboxError> {
        let entry = AuditEntry {
            id: Uuid::new_v4(),
            timestamp: Utc::now(),
            agent,
            operation: operation.into(),
            target: target.into(),
            decision,
            details: details.into(),
        };
        if let Some(path) = &self.file_path {
            let mut file = OpenOptions::new().create(true).append(true).open(path)?;
            if let Ok(line) = serde_json::to_string(&entry) {
                writeln!(file, "{line}")?;
            }
        }
        self.entries.push(entry.clone());
        Ok(entry)
    }

    pub fn entries(&self) -> &[AuditEntry] {
        &self.entries
    }
}

/// Metadata for an Orchestra-managed Git worktree created to isolate concurrent edits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedWorktree {
    pub id: String,
    pub root: PathBuf,
    pub source_repo: PathBuf,
    pub head_sha: String,
    pub created_at: DateTime<Utc>,
}

/// Summary of modifications inside a worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeDiffSummary {
    pub worktree_root: PathBuf,
    pub changed_files: Vec<String>,
    pub diff_stat: String,
}

/// Creates, inspects, and cleans up isolated detached Git worktrees for concurrent tasks.
#[derive(Debug, Clone)]
pub struct WorktreeManager {
    managed_root: PathBuf,
}

impl WorktreeManager {
    pub fn new(managed_root: PathBuf) -> Self {
        Self { managed_root }
    }

    pub fn managed_root(&self) -> &Path {
        &self.managed_root
    }

    /// Verify that `source_cwd` is inside a Git repository with at least one commit, which
    /// `create` needs. Returns the repository root. Callers use it to refuse isolated runs up
    /// front instead of discovering the problem task by task.
    pub fn ensure_source_ready(&self, source_cwd: &Path) -> Result<PathBuf, SandboxError> {
        let source_repo = git_repo_root(source_cwd).map_err(|err| {
            SandboxError::Worktree(format!(
                "{} is not inside a Git repository ({err}); worktree isolation needs `git init` \
                 and an initial commit",
                source_cwd.display()
            ))
        })?;
        git_stdout(&source_repo, ["rev-parse", "--verify", "HEAD^{commit}"]).map_err(|err| {
            SandboxError::Worktree(format!(
                "repository {} has no commits yet ({err}); create an initial commit before \
                 using worktree isolation",
                source_repo.display()
            ))
        })?;
        Ok(source_repo)
    }

    /// Whether removing `worktree` would lose work: modified or untracked files, or commits
    /// made on top of the revision it was created from.
    pub fn has_pending_work(&self, worktree: &ManagedWorktree) -> Result<bool, SandboxError> {
        let status = git_stdout(&worktree.root, ["status", "--porcelain"])?;
        if !status.is_empty() {
            return Ok(true);
        }
        let head = git_stdout(&worktree.root, ["rev-parse", "HEAD"])?;
        Ok(head != worktree.head_sha)
    }

    /// Create a fresh detached worktree from `source_cwd` (optionally at `base_ref`, default HEAD).
    pub fn create(
        &self,
        source_cwd: &Path,
        label: Option<&str>,
        base_ref: Option<&str>,
    ) -> Result<ManagedWorktree, SandboxError> {
        fs::create_dir_all(&self.managed_root)?;
        let source_repo = git_repo_root(source_cwd)?;
        let rev = format!("{}^{{commit}}", base_ref.unwrap_or("HEAD"));
        let head_sha = git_stdout(&source_repo, ["rev-parse", "--verify", rev.as_str()])?;

        let short_id = Uuid::new_v4().simple().to_string()[..8].to_string();
        let folder_name = match label {
            Some(l) if !l.trim().is_empty() => {
                let sanitized: String = l
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' })
                    .take(24)
                    .collect();
                format!("{sanitized}-{short_id}")
            }
            _ => format!("wt-{short_id}"),
        };
        let worktree_root = self.managed_root.join(&folder_name);

        let add_result = git_run(
            &source_repo,
            [
                OsStr::new("worktree"),
                OsStr::new("add"),
                OsStr::new("--detach"),
                worktree_root.as_os_str(),
                OsStr::new(&head_sha),
            ],
        );

        if let Err(err) = add_result {
            let _ = fs::remove_dir_all(&worktree_root);
            return Err(err);
        }

        Ok(ManagedWorktree {
            id: folder_name,
            root: worktree_root,
            source_repo,
            head_sha,
            created_at: Utc::now(),
        })
    }

    /// Inspect modified files and `git diff --stat` inside a worktree.
    pub fn diff_summary(&self, worktree_root: &Path) -> Result<WorktreeDiffSummary, SandboxError> {
        let status = git_stdout(worktree_root, ["status", "--porcelain"])?;
        let changed_files: Vec<String> = status
            .lines()
            .filter_map(|line| {
                let trimmed = line.trim();
                if trimmed.len() > 3 {
                    Some(trimmed[2..].trim().to_string())
                } else {
                    None
                }
            })
            .collect();
        let diff_stat = git_stdout(worktree_root, ["diff", "--stat"]).unwrap_or_default();
        Ok(WorktreeDiffSummary {
            worktree_root: worktree_root.to_path_buf(),
            changed_files,
            diff_stat,
        })
    }

    /// List managed worktrees currently registered under `managed_root`.
    pub fn list(&self, source_cwd: &Path) -> Result<Vec<PathBuf>, SandboxError> {
        let source_repo = git_repo_root(source_cwd)?;
        let out = git_stdout(&source_repo, ["worktree", "list", "--porcelain"])?;
        let canonical_base =
            fs::canonicalize(&self.managed_root).unwrap_or_else(|_| self.managed_root.clone());

        let mut results = Vec::new();
        for line in out.lines() {
            if let Some(raw_path) = line.strip_prefix("worktree ") {
                let path = PathBuf::from(raw_path.trim());
                let canonical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                if canonical.starts_with(&canonical_base) {
                    results.push(path);
                }
            }
        }
        results.sort();
        Ok(results)
    }

    /// Remove a managed worktree (with `force = true` to clean up temporary task checkouts).
    pub fn remove(
        &self,
        source_cwd: &Path,
        worktree_root: &Path,
        force: bool,
    ) -> Result<(), SandboxError> {
        let source_repo = git_repo_root(source_cwd)?;
        let mut args: Vec<&OsStr> = vec![OsStr::new("worktree"), OsStr::new("remove")];
        if force {
            args.push(OsStr::new("--force"));
        }
        args.push(worktree_root.as_os_str());
        git_run(&source_repo, args)?;
        Ok(())
    }
}

fn hardened_git_command(cwd: &Path) -> std::process::Command {
    let mut cmd = background_command("git");
    for key in SCRUBBED_GIT_ENV_VARS {
        cmd.env_remove(key);
    }
    cmd.current_dir(cwd)
        .args(["-c", &format!("core.hooksPath={DISABLED_HOOKS_PATH}")])
        .args(["-c", "core.fsmonitor=false"]);
    cmd
}

fn git_run<I, S>(cwd: &Path, args: I) -> Result<std::process::Output, SandboxError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let output = hardened_git_command(cwd).args(args).output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(SandboxError::GitFailed(detail));
    }
    Ok(output)
}

fn git_stdout<I, S>(cwd: &Path, args: I) -> Result<String, SandboxError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let output = git_run(cwd, args)?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn git_repo_root(cwd: &Path) -> Result<PathBuf, SandboxError> {
    let raw = git_stdout(cwd, ["rev-parse", "--show-toplevel"])?;
    Ok(PathBuf::from(raw))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn policy_engine_enforces_command_and_credential_boundaries() {
        let policy = PolicyEngine::default();
        assert_eq!(
            policy.evaluate_command("rm -rf /").decision,
            PolicyDecision::Deny
        );
        assert_eq!(
            policy.evaluate_command("git push --force origin main").decision,
            PolicyDecision::Prompt
        );
        assert_eq!(
            policy.evaluate_command("cargo test --workspace").decision,
            PolicyDecision::Allow
        );

        let root = PathBuf::from("/workspace/project");
        assert_eq!(
            policy
                .evaluate_path(&root, Path::new("/home/user/.codex/auth.json"))
                .decision,
            PolicyDecision::Deny
        );
        assert_eq!(
            policy
                .evaluate_path(&root, Path::new("/workspace/project/.env"))
                .decision,
            PolicyDecision::Deny
        );
        assert_eq!(
            policy
                .evaluate_path(&root, Path::new("/workspace/project/src/main.rs"))
                .decision,
            PolicyDecision::Allow
        );
    }

    #[test]
    fn worktree_manager_creates_diffs_and_removes_isolated_checkout() {
        let tmp = tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let wt_base = tmp.path().join("worktrees");
        fs::create_dir_all(&repo).unwrap();

        // Initialize a real temporary git repo with one commit.
        git_run(&repo, ["init"]).unwrap();
        git_run(&repo, ["config", "user.email", "test@example.com"]).unwrap();
        git_run(&repo, ["config", "user.name", "Test User"]).unwrap();
        fs::write(repo.join("README.md"), "hello\n").unwrap();
        git_run(&repo, ["add", "."]).unwrap();
        git_run(&repo, ["commit", "-m", "init"]).unwrap();

        let mgr = WorktreeManager::new(wt_base);
        let wt = mgr.create(&repo, Some("task-1"), None).unwrap();
        assert!(wt.root.join("README.md").exists());

        // Edit inside the isolated worktree without touching the source repo!
        fs::write(wt.root.join("README.md"), "hello from worktree\n").unwrap();
        assert_eq!(fs::read_to_string(repo.join("README.md")).unwrap(), "hello\n");

        let diff = mgr.diff_summary(&wt.root).unwrap();
        assert!(diff.changed_files.iter().any(|f| f.contains("README.md")));

        let listed = mgr.list(&repo).unwrap();
        assert_eq!(listed.len(), 1);

        mgr.remove(&repo, &wt.root, true).unwrap();
        assert!(!wt.root.exists());
    }

    #[test]
    fn ensure_source_ready_rejects_missing_repo_and_repo_without_commits() {
        let tmp = tempdir().unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("worktrees"));

        let plain = tmp.path().join("plain");
        fs::create_dir_all(&plain).unwrap();
        let err = mgr.ensure_source_ready(&plain).unwrap_err();
        assert!(err.to_string().contains("not inside a Git repository"), "{err}");

        let empty_repo = tmp.path().join("empty");
        fs::create_dir_all(&empty_repo).unwrap();
        git_run(&empty_repo, ["init"]).unwrap();
        let err = mgr.ensure_source_ready(&empty_repo).unwrap_err();
        assert!(err.to_string().contains("no commits yet"), "{err}");
    }

    #[test]
    fn has_pending_work_detects_edits_untracked_files_and_new_commits() {
        let tmp = tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        git_run(&repo, ["init"]).unwrap();
        git_run(&repo, ["config", "user.email", "test@example.com"]).unwrap();
        git_run(&repo, ["config", "user.name", "Test User"]).unwrap();
        fs::write(repo.join("README.md"), "hello\n").unwrap();
        git_run(&repo, ["add", "."]).unwrap();
        git_run(&repo, ["commit", "-m", "init"]).unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("worktrees"));
        assert!(mgr.ensure_source_ready(&repo).is_ok());

        let clean = mgr.create(&repo, Some("clean"), None).unwrap();
        assert!(!mgr.has_pending_work(&clean).unwrap());

        let untracked = mgr.create(&repo, Some("untracked"), None).unwrap();
        fs::write(untracked.root.join("new.txt"), "new\n").unwrap();
        assert!(mgr.has_pending_work(&untracked).unwrap());

        // A commit inside the worktree leaves `git status` clean but must still count as work.
        let committed = mgr.create(&repo, Some("committed"), None).unwrap();
        fs::write(committed.root.join("README.md"), "changed\n").unwrap();
        git_run(&committed.root, ["add", "."]).unwrap();
        git_run(&committed.root, ["commit", "-m", "agent change"]).unwrap();
        assert!(mgr.has_pending_work(&committed).unwrap());
    }
}
