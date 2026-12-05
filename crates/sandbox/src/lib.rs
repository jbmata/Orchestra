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

    /// Enforce both workspace/credential boundaries and an explicit per-task `affected_files` write scope.
    /// An empty `allowed_files` slice imposes no extra per-file restriction beyond `evaluate_path`.
    pub fn evaluate_write_scope(
        &self,
        workspace_root: &Path,
        candidate: &Path,
        allowed_files: &[String],
    ) -> PolicyEvaluation {
        let base = self.evaluate_path(workspace_root, candidate);
        if base.decision != PolicyDecision::Allow || allowed_files.is_empty() {
            return base;
        }

        let resolved_root =
            fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
        let resolved_cand = if candidate.is_absolute() {
            fs::canonicalize(candidate).unwrap_or_else(|_| candidate.to_path_buf())
        } else {
            fs::canonicalize(workspace_root.join(candidate))
                .unwrap_or_else(|_| resolved_root.join(candidate))
        };

        let rel = resolved_cand
            .strip_prefix(&resolved_root)
            .unwrap_or(candidate);
        let rel_str = rel.to_string_lossy();
        if path_matches_scope(&rel_str, allowed_files) {
            PolicyEvaluation {
                decision: PolicyDecision::Allow,
                matched_rule: None,
                reason: "path is within task affected_files scope".to_string(),
            }
        } else {
            PolicyEvaluation {
                decision: PolicyDecision::Deny,
                matched_rule: Some("outside_task_scope".to_string()),
                reason: format!(
                    "write to '{}' is outside task affected_files scope ({})",
                    rel_str.replace('\\', "/"),
                    allowed_files.join(", ")
                ),
            }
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

    /// Return the current `HEAD` commit SHA inside `worktree_root`.
    pub fn head_sha(&self, worktree_root: &Path) -> Result<String, SandboxError> {
        git_stdout(worktree_root, ["rev-parse", "HEAD"])
    }

    /// Package any uncommitted or untracked changes inside `worktree` into a local snapshot commit
    /// (without touching the user's main branch). Returns `Ok(Some(head_sha))` whenever the
    /// worktree has new commits relative to its creation `head_sha`, or `Ok(None)` if untouched.
    pub fn commit_snapshot(
        &self,
        worktree: &ManagedWorktree,
        message: &str,
    ) -> Result<Option<String>, SandboxError> {
        let status = git_stdout(&worktree.root, ["status", "--porcelain"])?;
        if !status.is_empty() {
            git_run(&worktree.root, ["add", "-A"])?;
            git_run(
                &worktree.root,
                [
                    "-c",
                    "user.name=Orchestra",
                    "-c",
                    "user.email=orchestra@local",
                    "commit",
                    "--no-gpg-sign",
                    "-m",
                    message,
                ],
            )?;
        }
        let head = git_stdout(&worktree.root, ["rev-parse", "HEAD"])?;
        if head != worktree.head_sha {
            Ok(Some(head))
        } else {
            Ok(None)
        }
    }

    /// Merge additional upstream task snapshot commits into `worktree` (used when a task depends
    /// on multiple parallel upstream tasks that modified files). Aborts cleanly on conflict and
    /// reports the conflicting file paths.
    pub fn merge_commits(
        &self,
        worktree: &ManagedWorktree,
        commits: &[String],
    ) -> Result<(), SandboxError> {
        for sha in commits {
            let merge_res = git_run(
                &worktree.root,
                [
                    "-c",
                    "user.name=Orchestra",
                    "-c",
                    "user.email=orchestra@local",
                    "merge",
                    "--no-edit",
                    "--no-gpg-sign",
                    sha.as_str(),
                ],
            );
            if let Err(err) = merge_res {
                let conflicts = git_stdout(&worktree.root, ["diff", "--name-only", "--diff-filter=U"])
                    .unwrap_or_default();
                let _ = git_run(&worktree.root, ["merge", "--abort"]);
                if !conflicts.is_empty() {
                    let files: Vec<&str> = conflicts.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
                    return Err(SandboxError::Worktree(format!(
                        "merge conflict while inheriting upstream commit {sha} on files: {}",
                        files.join(", ")
                    )));
                }
                return Err(SandboxError::Worktree(format!(
                    "failed to merge upstream commit {sha}: {err}"
                )));
            }
        }
        Ok(())
    }

    /// Return all repository-relative paths created, modified, or deleted in `worktree` relative to
    /// its initial `head_sha` (covering both committed and uncommitted/untracked edits).
    pub fn changed_files_since_base(
        &self,
        worktree: &ManagedWorktree,
    ) -> Result<Vec<String>, SandboxError> {
        let mut files = std::collections::BTreeSet::new();

        let tracked = git_stdout(&worktree.root, ["diff", "--name-only", worktree.head_sha.as_str()])?;
        for line in tracked.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                files.insert(trimmed.replace('\\', "/"));
            }
        }

        let untracked = git_stdout(
            &worktree.root,
            ["ls-files", "--others", "--exclude-standard"],
        )?;
        for line in untracked.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                files.insert(trimmed.replace('\\', "/"));
            }
        }

        Ok(files.into_iter().collect())
    }

    /// Return the sorted list of files changed in `worktree` that fall outside `allowed_files`.
    /// When `allowed_files` is empty, no scope restriction is applied (returns an empty `Vec`).
    pub fn out_of_scope_files(
        &self,
        worktree: &ManagedWorktree,
        allowed_files: &[String],
    ) -> Result<Vec<String>, SandboxError> {
        if allowed_files.is_empty() {
            return Ok(Vec::new());
        }
        let changed = self.changed_files_since_base(worktree)?;
        Ok(changed
            .into_iter()
            .filter(|path| !path_matches_scope(path, allowed_files))
            .collect())
    }

    /// Apply changes from a managed worktree path or snapshot commit SHA onto `target_cwd`'s
    /// working tree without committing (`git cherry-pick --no-commit`), returning the resolved SHA.
    pub fn apply_commit_to_repo(
        &self,
        target_cwd: &Path,
        commit_or_worktree: &str,
    ) -> Result<String, SandboxError> {
        let target_repo = git_repo_root(target_cwd)?;
        let candidate_path = Path::new(commit_or_worktree);
        let resolved_sha = if candidate_path.is_dir() {
            git_stdout(candidate_path, ["rev-parse", "--verify", "HEAD^{commit}"])?
        } else {
            git_stdout(
                &target_repo,
                ["rev-parse", "--verify", &format!("{commit_or_worktree}^{{commit}}")],
            )?
        };

        let pick = git_run(&target_repo, ["cherry-pick", "--no-commit", resolved_sha.as_str()]);
        if let Err(err) = pick {
            let conflicts = git_stdout(&target_repo, ["diff", "--name-only", "--diff-filter=U"])
                .unwrap_or_default();
            if !conflicts.is_empty() {
                let files: Vec<&str> = conflicts.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
                return Err(SandboxError::Worktree(format!(
                    "conflicts applying {resolved_sha} to {}: {} (resolve manually or run `git cherry-pick --abort`)",
                    target_repo.display(),
                    files.join(", ")
                )));
            }
            return Err(SandboxError::Worktree(format!(
                "failed to apply {resolved_sha}: {err}"
            )));
        }
        Ok(resolved_sha)
    }
}

fn normalize_scope_path(raw: &str) -> Option<String> {
    let mut normalized = raw.trim().replace('\\', "/");
    while normalized.contains("//") {
        normalized = normalized.replace("//", "/");
    }
    while let Some(stripped) = normalized.strip_prefix("./") {
        normalized = stripped.to_string();
    }
    let trimmed = normalized.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    #[cfg(windows)]
    let canonical = trimmed.to_ascii_lowercase();
    #[cfg(not(windows))]
    let canonical = trimmed.to_string();
    Some(canonical)
}

pub fn path_matches_scope(changed_rel_path: &str, allowed_files: &[String]) -> bool {
    let Some(changed) = normalize_scope_path(changed_rel_path) else {
        return false;
    };
    allowed_files.iter().any(|allowed| {
        let Some(entry) = normalize_scope_path(allowed) else {
            return false;
        };
        if changed == entry {
            return true;
        }
        // Allow directory-prefix declarations (e.g. `crates/foo` or `crates/foo/`).
        changed.starts_with(&format!("{entry}/"))
    })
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

    #[test]
    fn snapshot_merge_scope_gate_and_apply_work_end_to_end() {
        let tmp = tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join("src")).unwrap();
        git_run(&repo, ["init"]).unwrap();
        git_run(&repo, ["config", "user.email", "test@example.com"]).unwrap();
        git_run(&repo, ["config", "user.name", "Test User"]).unwrap();
        fs::write(repo.join("src/base.txt"), "base\n").unwrap();
        git_run(&repo, ["add", "."]).unwrap();
        git_run(&repo, ["commit", "-m", "init"]).unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("worktrees"));

        // Task A creates src/a.txt and snapshots it.
        let wt_a = mgr.create(&repo, Some("a"), None).unwrap();
        fs::write(wt_a.root.join("src/a.txt"), "from A\n").unwrap();
        assert!(
            mgr.out_of_scope_files(&wt_a, &["src/a.txt".to_string()])
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            mgr.out_of_scope_files(&wt_a, &["src/only_other.txt".to_string()])
                .unwrap(),
            vec!["src/a.txt".to_string()]
        );
        let sha_a = mgr
            .commit_snapshot(&wt_a, "orchestra(task:a)")
            .unwrap()
            .expect("snapshot commit for A");

        // Parallel Task B creates src/b.txt from base HEAD and snapshots it.
        let wt_b = mgr.create(&repo, Some("b"), None).unwrap();
        fs::write(wt_b.root.join("src/b.txt"), "from B\n").unwrap();
        let sha_b = mgr
            .commit_snapshot(&wt_b, "orchestra(task:b)")
            .unwrap()
            .expect("snapshot commit for B");

        // Task C depends on both A and B: inherits sha_a and merges sha_b cleanly!
        let wt_c = mgr.create(&repo, Some("c"), Some(&sha_a)).unwrap();
        mgr.merge_commits(&wt_c, &[sha_b]).unwrap();
        assert_eq!(
            fs::read_to_string(wt_c.root.join("src/a.txt")).unwrap().trim(),
            "from A"
        );
        assert_eq!(
            fs::read_to_string(wt_c.root.join("src/b.txt")).unwrap().trim(),
            "from B"
        );

        // Conflicting merge is rejected cleanly with the conflicting path named.
        let wt_conflict_1 = mgr.create(&repo, Some("conf1"), None).unwrap();
        fs::write(wt_conflict_1.root.join("src/base.txt"), "branch 1\n").unwrap();
        let sha_c1 = mgr.commit_snapshot(&wt_conflict_1, "c1").unwrap().unwrap();
        let wt_conflict_2 = mgr.create(&repo, Some("conf2"), None).unwrap();
        fs::write(wt_conflict_2.root.join("src/base.txt"), "branch 2\n").unwrap();
        let sha_c2 = mgr.commit_snapshot(&wt_conflict_2, "c2").unwrap().unwrap();
        let wt_merge_fail = mgr.create(&repo, Some("mergefail"), Some(&sha_c1)).unwrap();
        let err = mgr.merge_commits(&wt_merge_fail, &[sha_c2]).unwrap_err();
        assert!(err.to_string().contains("src/base.txt"), "{err}");

        // PolicyEngine::evaluate_write_scope enforces per-task allowed_files.
        let policy = PolicyEngine::default();
        assert_eq!(
            policy
                .evaluate_write_scope(&repo, Path::new("src/a.txt"), &["src/".to_string()])
                .decision,
            PolicyDecision::Allow
        );
        assert_eq!(
            policy
                .evaluate_write_scope(&repo, Path::new("README.md"), &["src/a.txt".to_string()])
                .decision,
            PolicyDecision::Deny
        );

        // Applying snapshot commit A onto the user's repo stages src/a.txt without committing.
        let applied = mgr.apply_commit_to_repo(&repo, &sha_a).unwrap();
        assert_eq!(applied, sha_a);
        assert_eq!(
            fs::read_to_string(repo.join("src/a.txt")).unwrap().trim(),
            "from A"
        );
    }
}
