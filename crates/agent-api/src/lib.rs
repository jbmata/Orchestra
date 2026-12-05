//! Provider-agnostic traits and domain types for external AI CLI adapters.

use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use orchestra_events::{AgentEvent, AgentKind, TokenUsage};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Structured errors returned by `AgentBackend` implementations.
#[derive(Debug, Error)]
pub enum AgentError {
    #[error("CLI binary '{binary}' for agent '{agent}' was not found in PATH")]
    CliNotFound { agent: AgentKind, binary: String },

    #[error("agent '{agent}' is not authenticated: {reason}")]
    NotAuthenticated { agent: AgentKind, reason: String },

    #[error("agent '{agent}' hit a rate or usage limit: {message}")]
    RateLimited {
        agent: AgentKind,
        message: String,
        retry_after_secs: Option<u64>,
    },

    #[error("agent '{agent}' execution failed (exit code {exit_code:?}): {message}")]
    ExecutionFailed {
        agent: AgentKind,
        exit_code: Option<i32>,
        message: String,
    },

    #[error("agent '{agent}' execution was cancelled")]
    Cancelled { agent: AgentKind },

    #[error("agent '{agent}' execution timed out after {timeout_secs}s")]
    Timeout { agent: AgentKind, timeout_secs: u64 },

    #[error("agent '{agent}' does not support requested sandbox policy {policy:?}: {reason}")]
    UnsupportedSandbox {
        agent: AgentKind,
        policy: SandboxPolicy,
        reason: String,
    },

    #[error("invalid session '{session_id}' for agent '{agent}': {reason}")]
    InvalidSession {
        agent: AgentKind,
        session_id: String,
        reason: String,
    },

    #[error("protocol parse error for agent '{agent}': {message}")]
    ProtocolError { agent: AgentKind, message: String },

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("{0}")]
    Other(String),
}

/// Delivers adapter events without allowing a stalled receiver to outlive the task budget.
pub struct TaskEventSender {
    sender: mpsc::Sender<AgentEvent>,
    agent: AgentKind,
    cancel: CancellationToken,
    deadline: Option<tokio::time::Instant>,
    timeout_secs: u64,
}

impl TaskEventSender {
    pub fn new(
        sender: mpsc::Sender<AgentEvent>,
        agent: AgentKind,
        cancel: CancellationToken,
        timeout_secs: Option<u64>,
    ) -> Self {
        Self {
            sender,
            agent,
            cancel,
            deadline: timeout_secs.map(|s| tokio::time::Instant::now() + Duration::from_secs(s)),
            timeout_secs: timeout_secs.unwrap_or(0),
        }
    }

    pub fn remaining_timeout(&self) -> Option<Duration> {
        self.deadline
            .map(|deadline| deadline.saturating_duration_since(tokio::time::Instant::now()))
    }

    /// Terminal notifications remain best-effort once cancellation or the deadline has fired.
    pub fn try_send(&self, event: AgentEvent) -> Result<(), mpsc::error::TrySendError<AgentEvent>> {
        self.sender.try_send(event)
    }

    pub async fn send(&self, event: AgentEvent) -> Result<(), AgentError> {
        let timeout = async {
            match self.deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Err(AgentError::Cancelled { agent: self.agent.clone() }),
            _ = timeout => Err(AgentError::Timeout {
                agent: self.agent.clone(),
                timeout_secs: self.timeout_secs,
            }),
            result = self.sender.send(event) => {
                // Observers may disconnect without cancelling the underlying task.
                let _ = result;
                Ok(())
            }
        }
    }
}

/// Availability metadata for an installed external CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliAvailability {
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

impl CliAvailability {
    pub fn missing(details: impl Into<String>) -> Self {
        Self {
            installed: false,
            binary_path: None,
            version: None,
            details: Some(details.into()),
        }
    }
}

/// Authentication status reported by an adapter without reading raw OAuth secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AuthStatus {
    Authenticated {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        method: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
    },
    Unauthenticated {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Unknown {
        reason: String,
    },
}

impl AuthStatus {
    /// Returns true if the agent is confirmed authenticated.
    pub fn is_authenticated(&self) -> bool {
        matches!(self, Self::Authenticated { .. })
    }

    /// Returns true if the agent is explicitly unauthenticated.
    pub fn is_unauthenticated(&self) -> bool {
        matches!(self, Self::Unauthenticated { .. })
    }
}

/// Official interactive command used to authenticate with a provider CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginInstruction {
    pub command: String,
    pub args: Vec<String>,
    pub description: String,
}

impl LoginInstruction {
    pub fn full_command(&self) -> String {
        if self.args.is_empty() {
            self.command.clone()
        } else {
            format!("{} {}", self.command, self.args.join(" "))
        }
    }
}

/// Capabilities supported by a given CLI adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCapabilities {
    pub streaming_deltas: bool,
    pub session_resume: bool,
    pub tool_use: bool,
    pub file_editing: bool,
    pub mcp_support: bool,
    pub native_sandbox: bool,
    pub auth_check_supported: bool,
    pub known_models: Vec<String>,
}

/// Normalized sandbox / approval policy requested by the orchestrator.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxPolicy {
    /// Read-only inspection without mutating workspace files.
    ReadOnly,
    /// Allow edits within the active workspace.
    #[default]
    WorkspaceWrite,
    /// Full local access (use only when externally sandboxed or explicitly approved).
    FullAccess,
    /// Delegate to the provider CLI's configured default.
    ProviderDefault,
}

impl FromStr for SandboxPolicy {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "read-only" | "readonly" | "plan" => Ok(Self::ReadOnly),
            "workspace-write" | "workspace" | "auto-edit" | "auto_edit" => Ok(Self::WorkspaceWrite),
            "full-access" | "danger-full-access" | "yolo" => Ok(Self::FullAccess),
            "default" | "provider-default" => Ok(Self::ProviderDefault),
            other => Err(format!("unknown sandbox policy: {other}")),
        }
    }
}

/// High-level category of a task used by the router and planner.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum TaskKind {
    Coding,
    Debugging,
    Refactoring,
    CodeReview,
    Architecture,
    Documentation,
    Research,
    Testing,
    #[default]
    General,
}

impl fmt::Display for TaskKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Coding => "coding",
            Self::Debugging => "debugging",
            Self::Refactoring => "refactoring",
            Self::CodeReview => "code-review",
            Self::Architecture => "architecture",
            Self::Documentation => "documentation",
            Self::Research => "research",
            Self::Testing => "testing",
            Self::General => "general",
        };
        f.write_str(label)
    }
}

impl FromStr for TaskKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "coding" | "code" | "implement" => Ok(Self::Coding),
            "debugging" | "debug" | "fix" => Ok(Self::Debugging),
            "refactoring" | "refactor" => Ok(Self::Refactoring),
            "code-review" | "review" => Ok(Self::CodeReview),
            "architecture" | "arch" | "design" => Ok(Self::Architecture),
            "documentation" | "docs" | "latex" => Ok(Self::Documentation),
            "research" | "analysis" => Ok(Self::Research),
            "testing" | "test" | "tests" => Ok(Self::Testing),
            "general" => Ok(Self::General),
            other => Err(format!("unknown task kind: {other}")),
        }
    }
}

/// Request to initialize a logical session handle on a backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSessionRequest {
    pub working_dir: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub sandbox: SandboxPolicy,
}

/// Handle representing a provider session managed by an adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHandle {
    pub internal_id: Uuid,
    pub agent: AgentKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_session_id: Option<String>,
    pub working_dir: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Normalized reasoning / thinking effort level translated to each provider's native CLI flag.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum ReasoningEffort {
    Low,
    Medium,
    High,
    Max,
}

impl fmt::Display for ReasoningEffort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Max => "max",
        };
        f.write_str(label)
    }
}

impl FromStr for ReasoningEffort {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "low" | "bajo" => Ok(Self::Low),
            "medium" | "med" | "medio" => Ok(Self::Medium),
            "high" | "alto" => Ok(Self::High),
            "max" | "xhigh" | "maximo" | "máximo" => Ok(Self::Max),
            other => Err(format!("unknown reasoning effort: {other}")),
        }
    }
}

/// Request to execute a task on a specific backend adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskExecutionRequest {
    pub task_id: Uuid,
    pub prompt: String,
    pub working_dir: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    #[serde(default)]
    pub sandbox: SandboxPolicy,
    /// When true, the adapter must guarantee real OS-level sandboxing or fail with `UnsupportedSandbox`.
    #[serde(default)]
    pub require_os_sandbox: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub extra_args: Vec<String>,
}

impl TaskExecutionRequest {
    pub fn new(prompt: impl Into<String>, working_dir: PathBuf) -> Self {
        Self {
            task_id: Uuid::new_v4(),
            prompt: prompt.into(),
            working_dir,
            provider_session_id: None,
            model: None,
            reasoning_effort: None,
            sandbox: SandboxPolicy::default(),
            require_os_sandbox: false,
            timeout_secs: None,
            extra_args: Vec::new(),
        }
    }
}

/// Aggregated result returned when a task execution finishes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskExecutionResult {
    pub task_id: Uuid,
    pub agent: AgentKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_session_id: Option<String>,
    pub final_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
    pub duration_ms: u64,
    pub exit_code: i32,
    pub rate_limited: bool,
    pub cancelled: bool,
}

/// Diagnostic snapshot combining CLI detection, auth state, and capabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDiagnostics {
    pub agent: AgentKind,
    pub display_name: String,
    pub availability: CliAvailability,
    pub auth: AuthStatus,
    pub capabilities: AgentCapabilities,
    pub login: LoginInstruction,
}

/// An action an agent asks permission for before performing it. Only transports that pause the
/// agent and wait for an answer (such as `codex app-server`) can produce these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ApprovalRequest {
    /// Run a shell command.
    Command {
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<PathBuf>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Create, modify or delete files.
    FileChange {
        paths: Vec<PathBuf>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

impl ApprovalRequest {
    /// Short human-readable description used in events and audit entries.
    pub fn summary(&self) -> String {
        match self {
            Self::Command { command, .. } => format!("run `{command}`"),
            Self::FileChange { paths, .. } => {
                let list: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
                format!("edit {}", list.join(", "))
            }
        }
    }
}

/// Answer to an [`ApprovalRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ApprovalDecision {
    Approve,
    Deny { reason: String },
}

/// Task context an [`ApprovalHandler`] needs to judge a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalContext {
    pub agent: AgentKind,
    pub task_id: Uuid,
    /// Directory the task runs in; file changes outside it are not routinely allowed.
    pub workspace_root: PathBuf,
}

/// Decides, on the orchestrator's side, whether an agent may perform an action.
pub trait ApprovalHandler: Send + Sync {
    fn decide<'a>(
        &'a self,
        ctx: &'a ApprovalContext,
        request: &'a ApprovalRequest,
    ) -> BoxFuture<'a, ApprovalDecision>;
}

/// Fail-closed handler: denies everything. Used when no policy has been configured.
#[derive(Debug, Clone, Copy, Default)]
pub struct DenyAllApprovals;

impl ApprovalHandler for DenyAllApprovals {
    fn decide<'a>(
        &'a self,
        _ctx: &'a ApprovalContext,
        _request: &'a ApprovalRequest,
    ) -> BoxFuture<'a, ApprovalDecision> {
        Box::pin(async {
            ApprovalDecision::Deny {
                reason: "no approval policy is configured".to_string(),
            }
        })
    }
}

/// Common provider-agnostic trait implemented by every external CLI adapter.
///
/// Uses boxed futures so adapters can be stored polymorphically as `Arc<dyn AgentBackend>`.
pub trait AgentBackend: Send + Sync {
    fn kind(&self) -> AgentKind;

    fn display_name(&self) -> &str;

    fn detect(&self) -> BoxFuture<'_, Result<CliAvailability, AgentError>>;

    fn auth_status(&self) -> BoxFuture<'_, Result<AuthStatus, AgentError>>;

    fn login_instruction(&self) -> LoginInstruction;

    fn capabilities(&self) -> AgentCapabilities;

    fn create_session(
        &self,
        request: CreateSessionRequest,
    ) -> BoxFuture<'_, Result<SessionHandle, AgentError>>;

    fn resume_session(
        &self,
        provider_session_id: &str,
        working_dir: PathBuf,
    ) -> BoxFuture<'_, Result<SessionHandle, AgentError>>;

    fn execute_task(
        &self,
        request: TaskExecutionRequest,
        event_tx: mpsc::Sender<AgentEvent>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<TaskExecutionResult, AgentError>>;
}

// Compile-time check that `AgentBackend` remains object-safe.
const _: Option<&dyn AgentBackend> = None;

/// Remove ANSI terminal escape sequences (colors, cursor moves) from CLI output so error
/// messages read cleanly in logs and in the GUI.
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            // CSI: ESC [ parameters... final byte in '@'..='~'
            Some('[') => {
                chars.next();
                for n in chars.by_ref() {
                    if ('@'..='~').contains(&n) {
                        break;
                    }
                }
            }
            // OSC: ESC ] ... terminated by BEL or ESC \
            Some(']') => {
                chars.next();
                while let Some(n) = chars.next() {
                    if n == '\u{7}' {
                        break;
                    }
                    if n == '\u{1b}' {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {
                chars.next();
            }
        }
    }
    out
}

/// Heuristic detector for provider rate-limit / quota exhaustion messages.
pub fn detect_rate_limit(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let patterns = [
        "rate limit",
        "rate_limit",
        "too many requests",
        "status 429",
        "http 429",
        "error 429",
        "quota exceeded",
        "usage limit",
        "resource_exhausted",
        "resource exhausted",
    ];
    if patterns.iter().any(|p| lower.contains(p)) {
        Some(text.trim().to_string())
    } else {
        None
    }
}

/// Heuristic detector for unauthenticated / expired login messages in CLI output.
pub fn detect_auth_failure(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let patterns = [
        "not logged in",
        "authentication required",
        "please log in",
        "please sign in",
        "unauthorized",
        "invalid credentials",
        "login required",
        "run `codex login`",
        "run `claude auth login`",
    ];
    patterns.iter().any(|p| lower.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn task_event_delivery_obeys_budget_on_a_full_initial_channel() {
        let (tx, _paused_receiver) = mpsc::channel(1);
        tx.send(AgentEvent::TurnStarted).await.unwrap();
        let cancel = CancellationToken::new();
        let events = TaskEventSender::new(tx.clone(), AgentKind::Codex, cancel.clone(), Some(0));
        let result = events.send(AgentEvent::TurnStarted).await;
        assert!(matches!(
            result,
            Err(AgentError::Timeout {
                timeout_secs: 0,
                ..
            })
        ));

        cancel.cancel();
        let events = TaskEventSender::new(tx, AgentKind::Codex, cancel, None);
        let result = events.send(AgentEvent::TurnStarted).await;
        assert!(matches!(result, Err(AgentError::Cancelled { .. })));
    }

    #[test]
    fn strips_ansi_color_and_osc_sequences() {
        assert_eq!(strip_ansi("\u{1b}[31mred\u{1b}[0m text"), "red text");
        assert_eq!(strip_ansi("\u{1b}]8;;https://x\u{7}link\u{1b}]8;;\u{7}"), "link");
        assert_eq!(strip_ansi("plain"), "plain");
    }

    #[test]
    fn detects_common_rate_limit_and_auth_messages() {
        assert!(detect_rate_limit("HTTP 429: Too Many Requests").is_some());
        assert!(detect_rate_limit("RESOURCE_EXHAUSTED: quota exceeded").is_some());
        assert!(detect_rate_limit("compilation succeeded").is_none());

        assert!(detect_auth_failure("Error: Not logged in. Please sign in."));
        assert!(!detect_auth_failure("Task completed normally"));
    }

    #[test]
    fn parses_task_kind_and_sandbox_policy() {
        assert_eq!(
            "code-review".parse::<TaskKind>().unwrap(),
            TaskKind::CodeReview
        );
        assert_eq!("docs".parse::<TaskKind>().unwrap(), TaskKind::Documentation);
        assert_eq!(
            "read-only".parse::<SandboxPolicy>().unwrap(),
            SandboxPolicy::ReadOnly
        );
        assert_eq!(
            "workspace-write".parse::<SandboxPolicy>().unwrap(),
            SandboxPolicy::WorkspaceWrite
        );
    }
}
