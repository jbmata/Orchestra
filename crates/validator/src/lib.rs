//! Objective, deterministic result validation pipeline with optional cross-agent review.

use orchestra_events::AgentKind;
use orchestra_executor::{ProcessSpec, background_command, run_streaming_lines};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Error)]
pub enum ValidatorError {
    #[error("validation command execution failed: {0}")]
    Command(String),

    #[error("I/O error during validation: {0}")]
    Io(#[from] std::io::Error),
}

/// Kind of objective check executed by `ValidationPipeline`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckKind {
    Compilation,
    UnitTests,
    IntegrationTests,
    StaticAnalysis,
    GitDiff,
    FileAssertion,
    CrossReview,
}

/// External deterministic command check (e.g. `cargo check`, `cargo test`, `cargo clippy`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandCheckSpec {
    pub name: String,
    pub kind: CheckKind,
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    #[serde(default = "default_true")]
    pub required: bool,
}

fn default_true() -> bool {
    true
}

/// Deterministic assertion on a file produced or edited by an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileAssertionSpec {
    pub name: String,
    pub path: PathBuf,
    pub must_exist: bool,
    #[serde(default)]
    pub must_contain: Vec<String>,
    #[serde(default)]
    pub must_not_contain: Vec<String>,
    #[serde(default = "default_true")]
    pub required: bool,
}

/// Deterministic Git diff boundary and non-empty check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitDiffCheckSpec {
    pub name: String,
    pub cwd: PathBuf,
    #[serde(default)]
    pub allowed_prefixes: Vec<String>,
    #[serde(default)]
    pub require_non_empty: bool,
    #[serde(default = "default_true")]
    pub required: bool,
}

/// Outcome of a single validation check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    pub name: String,
    pub kind: CheckKind,
    pub passed: bool,
    pub required: bool,
    pub duration_ms: u64,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

/// Complete report returned by `ValidationPipeline::run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationReport {
    pub passed: bool,
    pub total_checks: usize,
    pub passed_checks: usize,
    pub failed_required_checks: usize,
    pub duration_ms: u64,
    pub checks: Vec<CheckResult>,
}

/// Runs deterministic checks in order (compilation -> tests -> static analysis -> diff -> assertions).
#[derive(Debug, Default, Clone)]
pub struct ValidationPipeline {
    command_checks: Vec<CommandCheckSpec>,
    file_assertions: Vec<FileAssertionSpec>,
    git_diff_checks: Vec<GitDiffCheckSpec>,
}

impl ValidationPipeline {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_command_check(mut self, spec: CommandCheckSpec) -> Self {
        self.command_checks.push(spec);
        self
    }

    pub fn add_file_assertion(mut self, spec: FileAssertionSpec) -> Self {
        self.file_assertions.push(spec);
        self
    }

    pub fn add_git_diff_check(mut self, spec: GitDiffCheckSpec) -> Self {
        self.git_diff_checks.push(spec);
        self
    }

    /// Standard Rust workspace verification preset (`cargo check`, `cargo test`, `cargo clippy`).
    pub fn rust_workspace_preset(cwd: PathBuf, toolchain: Option<&str>) -> Self {
        let make_args = |base: &[&str]| -> Vec<String> {
            let mut v = Vec::new();
            if let Some(tc) = toolchain {
                v.push(format!("+{tc}"));
            }
            v.extend(base.iter().map(|s| (*s).to_string()));
            v
        };
        Self::new()
            .add_command_check(CommandCheckSpec {
                name: "cargo_check".to_string(),
                kind: CheckKind::Compilation,
                program: "cargo".to_string(),
                args: make_args(&["check", "--workspace"]),
                cwd: cwd.clone(),
                timeout_secs: Some(300),
                required: true,
            })
            .add_command_check(CommandCheckSpec {
                name: "cargo_test".to_string(),
                kind: CheckKind::UnitTests,
                program: "cargo".to_string(),
                args: make_args(&["test", "--workspace"]),
                cwd: cwd.clone(),
                timeout_secs: Some(300),
                required: true,
            })
            .add_command_check(CommandCheckSpec {
                name: "cargo_clippy".to_string(),
                kind: CheckKind::StaticAnalysis,
                program: "cargo".to_string(),
                args: make_args(&["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"]),
                cwd,
                timeout_secs: Some(300),
                required: false,
            })
    }

    pub async fn run(&self, cancel: CancellationToken) -> Result<ValidationReport, ValidatorError> {
        let started = Instant::now();
        let mut checks = Vec::new();

        for spec in &self.command_checks {
            if cancel.is_cancelled() {
                break;
            }
            checks.push(run_command_check(spec, cancel.clone()).await);
        }

        for spec in &self.git_diff_checks {
            checks.push(run_git_diff_check(spec));
        }

        for spec in &self.file_assertions {
            checks.push(run_file_assertion(spec));
        }

        let total_checks = checks.len();
        let passed_checks = checks.iter().filter(|c| c.passed).count();
        let failed_required_checks = checks.iter().filter(|c| c.required && !c.passed).count();

        Ok(ValidationReport {
            passed: failed_required_checks == 0,
            total_checks,
            passed_checks,
            failed_required_checks,
            duration_ms: started.elapsed().as_millis() as u64,
            checks,
        })
    }
}

async fn run_command_check(spec: &CommandCheckSpec, cancel: CancellationToken) -> CheckResult {
    let started = Instant::now();
    let mut proc_spec = ProcessSpec::new(
        PathBuf::from(&spec.program),
        spec.args.clone(),
        spec.cwd.clone(),
    );
    proc_spec.timeout = spec.timeout_secs.map(Duration::from_secs);

    let mut stdout_tail = Vec::new();
    match run_streaming_lines(
        proc_spec,
        cancel,
        |line| {
            if stdout_tail.len() >= 40 {
                stdout_tail.remove(0);
            }
            stdout_tail.push(line);
        },
        |_| {},
    )
    .await
    {
        Ok(out) => {
            let passed = !out.cancelled && !out.timed_out && out.exit_code == 0;
            let summary = if out.cancelled {
                "cancelled".to_string()
            } else if out.timed_out {
                format!("timed out after {}s", spec.timeout_secs.unwrap_or(0))
            } else if passed {
                format!("passed (exit 0) in {}ms", out.duration_ms)
            } else {
                format!("failed (exit {})", out.exit_code)
            };
            let mut detail_parts = Vec::new();
            if !stdout_tail.is_empty() {
                detail_parts.push(stdout_tail.join("\n"));
            }
            if !out.stderr_lines.is_empty() {
                let start = out.stderr_lines.len().saturating_sub(40);
                detail_parts.push(out.stderr_lines[start..].join("\n"));
            }
            CheckResult {
                name: spec.name.clone(),
                kind: spec.kind,
                passed,
                required: spec.required,
                duration_ms: out.duration_ms,
                summary,
                details: (!detail_parts.is_empty()).then(|| detail_parts.join("\n---\n")),
            }
        }
        Err(err) => CheckResult {
            name: spec.name.clone(),
            kind: spec.kind,
            passed: false,
            required: spec.required,
            duration_ms: started.elapsed().as_millis() as u64,
            summary: format!("failed to launch '{}': {err}", spec.program),
            details: None,
        },
    }
}

fn run_git_diff_check(spec: &GitDiffCheckSpec) -> CheckResult {
    let started = Instant::now();
    let output = background_command("git")
        .current_dir(&spec.cwd)
        .args(["status", "--porcelain"])
        .output();

    match output {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            let files: Vec<String> = text
                .lines()
                .filter_map(|line| {
                    let trimmed = line.trim();
                    (trimmed.len() > 2).then(|| trimmed[2..].trim().replace('\\', "/"))
                })
                .collect();

            if spec.require_non_empty && files.is_empty() {
                return CheckResult {
                    name: spec.name.clone(),
                    kind: CheckKind::GitDiff,
                    passed: false,
                    required: spec.required,
                    duration_ms: started.elapsed().as_millis() as u64,
                    summary: "expected workspace changes, but git working tree is clean".to_string(),
                    details: None,
                };
            }

            if !spec.allowed_prefixes.is_empty() {
                let disallowed: Vec<&String> = files
                    .iter()
                    .filter(|f| {
                        !spec
                            .allowed_prefixes
                            .iter()
                            .any(|prefix| f.starts_with(prefix))
                    })
                    .collect();
                if !disallowed.is_empty() {
                    return CheckResult {
                        name: spec.name.clone(),
                        kind: CheckKind::GitDiff,
                        passed: false,
                        required: spec.required,
                        duration_ms: started.elapsed().as_millis() as u64,
                        summary: format!(
                            "{} file(s) changed outside allowed scope",
                            disallowed.len()
                        ),
                        details: Some(
                            disallowed
                                .into_iter()
                                .cloned()
                                .collect::<Vec<_>>()
                                .join("\n"),
                        ),
                    };
                }
            }

            CheckResult {
                name: spec.name.clone(),
                kind: CheckKind::GitDiff,
                passed: true,
                required: spec.required,
                duration_ms: started.elapsed().as_millis() as u64,
                summary: format!("{} modified file(s) verified", files.len()),
                details: (!files.is_empty()).then(|| files.join("\n")),
            }
        }
        Ok(out) => CheckResult {
            name: spec.name.clone(),
            kind: CheckKind::GitDiff,
            passed: false,
            required: spec.required,
            duration_ms: started.elapsed().as_millis() as u64,
            summary: format!("git status failed: {}", String::from_utf8_lossy(&out.stderr)),
            details: None,
        },
        Err(err) => CheckResult {
            name: spec.name.clone(),
            kind: CheckKind::GitDiff,
            passed: false,
            required: spec.required,
            duration_ms: started.elapsed().as_millis() as u64,
            summary: format!("failed to run git: {err}"),
            details: None,
        },
    }
}

fn run_file_assertion(spec: &FileAssertionSpec) -> CheckResult {
    let started = Instant::now();
    let exists = Path::new(&spec.path).exists();
    if spec.must_exist && !exists {
        return CheckResult {
            name: spec.name.clone(),
            kind: CheckKind::FileAssertion,
            passed: false,
            required: spec.required,
            duration_ms: started.elapsed().as_millis() as u64,
            summary: format!("required file '{}' does not exist", spec.path.display()),
            details: None,
        };
    }
    if !spec.must_exist && exists {
        return CheckResult {
            name: spec.name.clone(),
            kind: CheckKind::FileAssertion,
            passed: false,
            required: spec.required,
            duration_ms: started.elapsed().as_millis() as u64,
            summary: format!("file '{}' should not exist", spec.path.display()),
            details: None,
        };
    }

    if exists && (!spec.must_contain.is_empty() || !spec.must_not_contain.is_empty()) {
        match fs::read_to_string(&spec.path) {
            Ok(content) => {
                let mut violations = Vec::new();
                for needle in &spec.must_contain {
                    if !content.contains(needle) {
                        violations.push(format!("missing expected text: '{needle}'"));
                    }
                }
                for forbidden in &spec.must_not_contain {
                    if content.contains(forbidden) {
                        violations.push(format!("found forbidden text: '{forbidden}'"));
                    }
                }
                if !violations.is_empty() {
                    return CheckResult {
                        name: spec.name.clone(),
                        kind: CheckKind::FileAssertion,
                        passed: false,
                        required: spec.required,
                        duration_ms: started.elapsed().as_millis() as u64,
                        summary: format!("{} content assertion(s) failed", violations.len()),
                        details: Some(violations.join("\n")),
                    };
                }
            }
            Err(err) => {
                return CheckResult {
                    name: spec.name.clone(),
                    kind: CheckKind::FileAssertion,
                    passed: false,
                    required: spec.required,
                    duration_ms: started.elapsed().as_millis() as u64,
                    summary: format!("could not read '{}': {err}", spec.path.display()),
                    details: None,
                };
            }
        }
    }

    CheckResult {
        name: spec.name.clone(),
        kind: CheckKind::FileAssertion,
        passed: true,
        required: spec.required,
        duration_ms: started.elapsed().as_millis() as u64,
        summary: format!("file assertion '{}' passed", spec.path.display()),
        details: None,
    }
}

/// Structured verdict returned by an independent cross-review agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossReviewVerdict {
    pub approved: bool,
    pub summary: String,
    #[serde(default)]
    pub issues: Vec<String>,
}

/// Build a focused prompt for cross-agent review (always run on an agent != author_agent).
pub fn build_cross_review_prompt(
    author_agent: &AgentKind,
    objective: &str,
    acceptance_criteria: &[String],
    diff_excerpt: &str,
    deterministic_report: &ValidationReport,
) -> String {
    let criteria = if acceptance_criteria.is_empty() {
        "- None specified".to_string()
    } else {
        acceptance_criteria
            .iter()
            .map(|c| format!("- {c}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "Perform an independent code review of changes authored by '{author_agent}'.\n\
         Objective: {objective}\n\
         Acceptance criteria:\n{criteria}\n\n\
         Deterministic checks already ran: passed={} ({}/{}).\n\n\
         Diff excerpt:\n```diff\n{diff_excerpt}\n```\n\n\
         Respond ONLY with JSON: {{\"approved\": true|false, \"summary\": \"...\", \"issues\": [\"...\"]}}",
        deterministic_report.passed,
        deterministic_report.passed_checks,
        deterministic_report.total_checks
    )
}

/// Parse a structured JSON verdict from a cross-review agent's output.
pub fn parse_cross_review_verdict(raw: &str) -> Option<CrossReviewVerdict> {
    let trimmed = raw.trim();
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str(&trimmed[start..=end]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn validation_pipeline_runs_deterministic_command_and_file_assertions() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("result.txt");
        fs::write(&target, "status: OK\n").unwrap();

        #[cfg(windows)]
        let (prog, args) = ("cmd".to_string(), vec!["/C".to_string(), "echo ok".to_string()]);
        #[cfg(not(windows))]
        let (prog, args) = ("sh".to_string(), vec!["-c".to_string(), "echo ok".to_string()]);

        let pipeline = ValidationPipeline::new()
            .add_command_check(CommandCheckSpec {
                name: "smoke".to_string(),
                kind: CheckKind::Compilation,
                program: prog,
                args,
                cwd: dir.path().to_path_buf(),
                timeout_secs: Some(10),
                required: true,
            })
            .add_file_assertion(FileAssertionSpec {
                name: "output_exists".to_string(),
                path: target,
                must_exist: true,
                must_contain: vec!["status: OK".to_string()],
                must_not_contain: vec!["PANIC".to_string()],
                required: true,
            });

        let report = pipeline.run(CancellationToken::new()).await.unwrap();
        assert!(report.passed);
        assert_eq!(report.passed_checks, 2);
        assert_eq!(report.failed_required_checks, 0);
    }

    #[test]
    fn parses_cross_review_verdict_json() {
        let raw = "```json\n{\"approved\":false,\"summary\":\"Missing edge case\",\"issues\":[\"Handle empty input\"]}\n```";
        let verdict = parse_cross_review_verdict(raw).expect("parses verdict");
        assert!(!verdict.approved);
        assert_eq!(verdict.issues, vec!["Handle empty input".to_string()]);
    }
}
