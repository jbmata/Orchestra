//! Adapter for the official OpenAI Codex CLI.
//!
//! Two transports: `codex exec --json` (default, one process per task, no approvals) and
//! `codex app-server` (JSON-RPC over stdio, see [`app_server`]), where Orchestra approves each
//! command and file change through an [`ApprovalHandler`].
//!
//! Wire schema verified against `openai/codex` commit `ebd0765aafa255d63ebf690ebdffe0164dc14a0c`
//! (`codex-rs/exec/src/exec_events.rs`, `codex-rs/exec/src/cli.rs`, `codex-rs/cli/src/login.rs`).

mod app_server;

use chrono::Utc;
use futures::future::BoxFuture;
use orchestra_agent_api::{
    AgentBackend, AgentCapabilities, AgentError, ApprovalHandler, AuthStatus, CliAvailability,
    CreateSessionRequest, LoginInstruction, SandboxPolicy, SessionHandle, TaskEventSender, TaskExecutionRequest,
    TaskExecutionResult, detect_auth_failure, detect_rate_limit,
};
use orchestra_events::{
    AgentEvent, AgentKind, ExecutionState, FileChange, FileChangeKind, TokenUsage, ToolStatus,
};
use orchestra_executor::{
    ProcessSpec, StreamLine, resolve_binary, run_probe_command, run_streaming_channel,
};
use serde_json::{Value, json};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const DEFAULT_BINARY: &str = "codex";
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// How the adapter talks to Codex.
#[derive(Clone, Default)]
enum Transport {
    /// `codex exec --json`: Codex runs its tools without consulting Orchestra.
    #[default]
    Exec,
    /// `codex app-server`: Codex asks before acting and `approvals` answers.
    AppServer { approvals: Arc<dyn ApprovalHandler> },
}

/// Adapter invoking the official `codex` CLI binary as an isolated child process.
#[derive(Clone, Default)]
pub struct CodexAdapter {
    binary_override: Option<PathBuf>,
    transport: Transport,
}

impl fmt::Debug for CodexAdapter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodexAdapter")
            .field("binary_override", &self.binary_override)
            .field("app_server", &self.uses_app_server())
            .finish()
    }
}

impl CodexAdapter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_binary(path: PathBuf) -> Self {
        Self {
            binary_override: Some(path),
            ..Self::default()
        }
    }

    /// Switch to the `codex app-server` transport. Every command and file change Codex asks to
    /// perform is answered by `approvals`.
    pub fn with_app_server(mut self, approvals: Arc<dyn ApprovalHandler>) -> Self {
        self.transport = Transport::AppServer { approvals };
        self
    }

    pub fn uses_app_server(&self) -> bool {
        matches!(self.transport, Transport::AppServer { .. })
    }

    fn resolve_exe(&self) -> Option<PathBuf> {
        resolve_binary(DEFAULT_BINARY, self.binary_override.as_deref())
    }

    /// Build exact CLI arguments for `codex exec --json`.
    pub fn build_exec_args(request: &TaskExecutionRequest) -> Vec<String> {
        let mut args = vec![
            "exec".to_string(),
            "--json".to_string(),
            "--skip-git-repo-check".to_string(),
            "-C".to_string(),
            request.working_dir.display().to_string(),
        ];

        if let Some(model) = &request.model {
            args.push("--model".to_string());
            args.push(model.clone());
        }

        if let Some(effort) = request.reasoning_effort {
            let level = match effort {
                orchestra_agent_api::ReasoningEffort::Low => "low",
                orchestra_agent_api::ReasoningEffort::Medium => "medium",
                orchestra_agent_api::ReasoningEffort::High => "high",
                orchestra_agent_api::ReasoningEffort::Max => "xhigh",
            };
            args.push("-c".to_string());
            args.push(format!("model_reasoning_effort={level}"));
        }

        match request.sandbox {
            SandboxPolicy::ReadOnly => {
                args.push("--sandbox".to_string());
                args.push("read-only".to_string());
            }
            SandboxPolicy::WorkspaceWrite => {
                args.push("--sandbox".to_string());
                args.push("workspace-write".to_string());
            }
            SandboxPolicy::FullAccess => {
                args.push("--sandbox".to_string());
                args.push("danger-full-access".to_string());
            }
            SandboxPolicy::ProviderDefault => {}
        }

        args.extend(request.extra_args.iter().cloned());

        let use_stdin = request.prompt.contains('\n') || request.prompt.contains('\r');
        let prompt_arg = if use_stdin {
            "-".to_string()
        } else {
            request.prompt.clone()
        };

        if let Some(session_id) = &request.provider_session_id {
            args.push("resume".to_string());
            args.push(session_id.clone());
            args.push(prompt_arg);
        } else {
            args.push(prompt_arg);
        }

        args
    }
}

impl AgentBackend for CodexAdapter {
    fn kind(&self) -> AgentKind {
        AgentKind::Codex
    }

    fn display_name(&self) -> &str {
        "OpenAI Codex CLI"
    }

    fn detect(&self) -> BoxFuture<'_, Result<CliAvailability, AgentError>> {
        Box::pin(async move {
            let Some(path) = self.resolve_exe() else {
                return Ok(CliAvailability::missing(
                    "Executable 'codex' not found in PATH",
                ));
            };

            let version = match run_probe_command(&path, &["--version"], PROBE_TIMEOUT).await {
                Ok(out) if out.exit_code == 0 => {
                    let text = if !out.stdout.is_empty() {
                        out.stdout
                    } else {
                        out.stderr
                    };
                    text.lines().next().map(|s| s.trim().to_string())
                }
                _ => None,
            };

            Ok(CliAvailability {
                installed: true,
                binary_path: Some(path),
                version,
                details: None,
            })
        })
    }

    fn auth_status(&self) -> BoxFuture<'_, Result<AuthStatus, AgentError>> {
        Box::pin(async move {
            let Some(path) = self.resolve_exe() else {
                return Ok(AuthStatus::Unauthenticated {
                    reason: Some("codex CLI is not installed".to_string()),
                });
            };

            match run_probe_command(&path, &["login", "status"], PROBE_TIMEOUT).await {
                Ok(out) => {
                    // `codex login status` writes its human-readable status to stderr.
                    let combined = if !out.stderr.is_empty() {
                        out.stderr.clone()
                    } else {
                        out.stdout.clone()
                    };
                    if out.exit_code == 0 {
                        let method = parse_codex_auth_method(&combined);
                        Ok(AuthStatus::Authenticated {
                            method: Some(method),
                            account: None,
                        })
                    } else if combined.to_ascii_lowercase().contains("not logged in") {
                        Ok(AuthStatus::Unauthenticated {
                            reason: Some(combined),
                        })
                    } else {
                        Ok(AuthStatus::Unknown {
                            reason: if combined.is_empty() {
                                format!("codex login status exited with code {}", out.exit_code)
                            } else {
                                combined
                            },
                        })
                    }
                }
                Err(err) => Ok(AuthStatus::Unknown {
                    reason: format!("failed to probe codex login status: {err}"),
                }),
            }
        })
    }

    fn login_instruction(&self) -> LoginInstruction {
        LoginInstruction {
            command: DEFAULT_BINARY.to_string(),
            args: vec!["login".to_string()],
            description: "Run `codex login` (or `codex login --device-auth` in headless terminals) to authenticate your OpenAI account.".to_string(),
        }
    }

    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities {
            // `codex exec --json` only emits complete messages; app-server streams deltas.
            streaming_deltas: self.uses_app_server(),
            session_resume: true,
            tool_use: true,
            file_editing: true,
            mcp_support: true,
            native_sandbox: true,
            auth_check_supported: true,
            known_models: vec![
                "gpt-5.3-codex".to_string(),
                "gpt-5.2-codex".to_string(),
                "o3".to_string(),
            ],
        }
    }

    fn create_session(
        &self,
        request: CreateSessionRequest,
    ) -> BoxFuture<'_, Result<SessionHandle, AgentError>> {
        Box::pin(async move {
            Ok(SessionHandle {
                internal_id: Uuid::new_v4(),
                agent: AgentKind::Codex,
                provider_session_id: None,
                working_dir: request.working_dir,
                model: request.model,
                created_at: Utc::now(),
            })
        })
    }

    fn resume_session(
        &self,
        provider_session_id: &str,
        working_dir: PathBuf,
    ) -> BoxFuture<'_, Result<SessionHandle, AgentError>> {
        let session_id = provider_session_id.to_string();
        Box::pin(async move {
            if session_id.trim().is_empty() {
                return Err(AgentError::InvalidSession {
                    agent: AgentKind::Codex,
                    session_id,
                    reason: "session id cannot be empty".to_string(),
                });
            }
            Ok(SessionHandle {
                internal_id: Uuid::new_v4(),
                agent: AgentKind::Codex,
                provider_session_id: Some(session_id),
                working_dir,
                model: None,
                created_at: Utc::now(),
            })
        })
    }

    fn execute_task(
        &self,
        request: TaskExecutionRequest,
        event_tx: mpsc::Sender<AgentEvent>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<TaskExecutionResult, AgentError>> {
        Box::pin(async move {
            if request.require_os_sandbox
                && matches!(
                    request.sandbox,
                    SandboxPolicy::FullAccess | SandboxPolicy::ProviderDefault
                )
            {
                return Err(AgentError::UnsupportedSandbox {
                    agent: AgentKind::Codex,
                    policy: request.sandbox,
                    reason: "OS sandbox guarantee requires ReadOnly or WorkspaceWrite policy"
                        .to_string(),
                });
            }

            let Some(program) = self.resolve_exe() else {
                return Err(AgentError::CliNotFound {
                    agent: AgentKind::Codex,
                    binary: DEFAULT_BINARY.to_string(),
                });
            };

            if let Transport::AppServer { approvals } = &self.transport {
                return app_server::execute(
                    program,
                    Arc::clone(approvals),
                    request,
                    event_tx,
                    cancel,
                )
                .await;
            }

            let event_tx =
                TaskEventSender::new(event_tx, self.kind(), cancel.clone(), request.timeout_secs);

            event_tx
                .send(AgentEvent::ExecutionStateChanged {
                    state: ExecutionState::Running,
                })
                .await?;

            let mut spec = ProcessSpec::new(
                program,
                Self::build_exec_args(&request),
                request.working_dir.clone(),
            );
            if request.prompt.contains('\n') || request.prompt.contains('\r') {
                spec.stdin_payload = Some(request.prompt.clone());
            }
            spec.timeout = event_tx.remaining_timeout();

            let (line_tx, mut line_rx) = mpsc::channel::<StreamLine>(256);
            let run_fut = run_streaming_channel(spec, cancel.clone(), line_tx);

            let mut provider_session_id = request.provider_session_id.clone();
            let mut final_text = String::new();
            let mut usage: Option<TokenUsage> = None;
            let mut rate_limit_msg: Option<String> = None;
            let mut auth_failed = false;
            let mut fatal_error: Option<String> = None;
            let mut last_error: Option<String> = None;

            let consume_fut = async {
                while let Some(chunk) = line_rx.recv().await {
                    match chunk {
                        StreamLine::Stdout(line) => {
                            for ev in parse_codex_jsonl_line(&line) {
                                match &ev {
                                    AgentEvent::SessionStarted {
                                        provider_session_id: sid,
                                        ..
                                    } => {
                                        provider_session_id = Some(sid.clone());
                                    }
                                    AgentEvent::MessageCompleted { text } => {
                                        final_text = text.clone();
                                    }
                                    AgentEvent::UsageReported { usage: u } => {
                                        usage = Some(u.clone());
                                    }
                                    AgentEvent::RateLimitDetected { message, .. } => {
                                        rate_limit_msg = Some(message.clone());
                                    }
                                    AgentEvent::Error { message, fatal } => {
                                        if detect_auth_failure(message) {
                                            auth_failed = true;
                                        }
                                        if *fatal {
                                            fatal_error = Some(message.clone());
                                        }
                                        last_error = Some(message.clone());
                                    }
                                    _ => {}
                                }
                                // Await delivery for real backpressure (zero silent event drops).
                                event_tx.send(ev).await?;
                            }
                        }
                        StreamLine::Stderr(stderr_line) => {
                            if let Some(msg) = detect_rate_limit(&stderr_line) {
                                rate_limit_msg = Some(msg.clone());
                                event_tx
                                    .send(AgentEvent::RateLimitDetected {
                                        message: msg,
                                        retry_after_secs: None,
                                    })
                                    .await?;
                            }
                            if detect_auth_failure(&stderr_line) {
                                auth_failed = true;
                            }
                        }
                    }
                }
                Ok::<(), AgentError>(())
            };

            let (run_res, consume_res) = tokio::join!(run_fut, consume_fut);
            let output = run_res.map_err(|err| AgentError::ExecutionFailed {
                agent: AgentKind::Codex,
                exit_code: None,
                message: err.to_string(),
            })?;

            if output.cancelled {
                let _ = event_tx.try_send(AgentEvent::TurnCancelled {
                    reason: Some("cancelled by caller".to_string()),
                });
                let _ = event_tx.try_send(AgentEvent::ExecutionStateChanged {
                    state: ExecutionState::Cancelled,
                });
                return Err(AgentError::Cancelled {
                    agent: AgentKind::Codex,
                });
            }

            if output.timed_out {
                let timeout_secs = request.timeout_secs.unwrap_or(0);
                let _ = event_tx.try_send(AgentEvent::ExecutionStateChanged {
                    state: ExecutionState::Failed,
                });
                return Err(AgentError::Timeout {
                    agent: AgentKind::Codex,
                    timeout_secs,
                });
            }

            consume_res?;

            if let Some(msg) = rate_limit_msg {
                event_tx
                    .send(AgentEvent::ExecutionStateChanged {
                        state: ExecutionState::Failed,
                    })
                    .await?;
                return Err(AgentError::RateLimited {
                    agent: AgentKind::Codex,
                    message: msg,
                    retry_after_secs: None,
                });
            }

            if auth_failed {
                event_tx
                    .send(AgentEvent::ExecutionStateChanged {
                        state: ExecutionState::Failed,
                    })
                    .await?;
                return Err(AgentError::NotAuthenticated {
                    agent: AgentKind::Codex,
                    reason: last_error
                        .or_else(|| output.stderr_lines.last().cloned())
                        .unwrap_or_else(|| {
                            "Codex CLI reported an authentication error".to_string()
                        }),
                });
            }

            if let Some(fatal_msg) = fatal_error {
                event_tx
                    .send(AgentEvent::ExecutionStateChanged {
                        state: ExecutionState::Failed,
                    })
                    .await?;
                return Err(AgentError::ExecutionFailed {
                    agent: AgentKind::Codex,
                    exit_code: Some(output.exit_code),
                    message: fatal_msg,
                });
            }

            if output.exit_code != 0 {
                let msg = last_error
                    .or_else(|| {
                        if output.stderr_lines.is_empty() {
                            None
                        } else {
                            Some(output.stderr_lines.join("\n"))
                        }
                    })
                    .unwrap_or_else(|| "codex exec exited with non-zero status".to_string());
                event_tx
                    .send(AgentEvent::ExecutionStateChanged {
                        state: ExecutionState::Failed,
                    })
                    .await?;
                return Err(AgentError::ExecutionFailed {
                    agent: AgentKind::Codex,
                    exit_code: Some(output.exit_code),
                    message: msg,
                });
            }

            event_tx
                .send(AgentEvent::ExecutionStateChanged {
                    state: ExecutionState::Completed,
                })
                .await?;

            Ok(TaskExecutionResult {
                task_id: request.task_id,
                agent: AgentKind::Codex,
                provider_session_id,
                final_text,
                usage,
                duration_ms: output.duration_ms,
                exit_code: output.exit_code,
                rate_limited: false,
                cancelled: false,
            })
        })
    }
}

fn parse_codex_auth_method(message: &str) -> String {
    let lower = message.to_ascii_lowercase();
    if lower.contains("chatgpt") {
        "chatgpt".to_string()
    } else if lower.contains("api key") {
        "api_key".to_string()
    } else if lower.contains("workload identity") {
        "workload_identity".to_string()
    } else if lower.contains("access token") {
        "access_token".to_string()
    } else {
        message
            .lines()
            .next()
            .unwrap_or("authenticated")
            .trim()
            .to_string()
    }
}

/// Pure parser that normalizes one JSONL line emitted by `codex exec --json`.
pub fn parse_codex_jsonl_line(line: &str) -> Vec<AgentEvent> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return vec![AgentEvent::RawDiagnostic {
            source: "codex.stdout".to_string(),
            payload: Value::String(trimmed.to_string()),
        }];
    };

    let Some(event_type) = val.get("type").and_then(Value::as_str) else {
        return vec![AgentEvent::RawDiagnostic {
            source: "codex.unknown".to_string(),
            payload: val,
        }];
    };

    match event_type {
        "thread.started" => {
            if let Some(thread_id) = val.get("thread_id").and_then(Value::as_str) {
                vec![AgentEvent::SessionStarted {
                    provider_session_id: thread_id.to_string(),
                    model: None,
                }]
            } else {
                vec![AgentEvent::RawDiagnostic {
                    source: "codex.thread.started".to_string(),
                    payload: val,
                }]
            }
        }
        "turn.started" => vec![AgentEvent::TurnStarted],
        "turn.completed" => {
            let usage = val.get("usage").map(parse_codex_usage);
            let mut out = Vec::new();
            if let Some(u) = &usage {
                out.push(AgentEvent::UsageReported { usage: u.clone() });
            }
            out.push(AgentEvent::TurnCompleted {
                final_text: None,
                usage,
                duration_ms: None,
            });
            out
        }
        "turn.failed" => {
            let message = val
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("codex turn failed")
                .to_string();
            emit_error_events(message, true)
        }
        "error" => {
            let message = val
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("codex stream error")
                .to_string();
            emit_error_events(message, true)
        }
        "item.started" | "item.updated" | "item.completed" => {
            let is_completed = event_type == "item.completed";
            match val.get("item") {
                Some(item) => parse_codex_item(item, is_completed),
                None => vec![AgentEvent::RawDiagnostic {
                    source: format!("codex.{event_type}"),
                    payload: val,
                }],
            }
        }
        _ => vec![AgentEvent::RawDiagnostic {
            source: format!("codex.{event_type}"),
            payload: val,
        }],
    }
}

fn parse_codex_usage(val: &Value) -> TokenUsage {
    TokenUsage {
        input_tokens: val.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
        cached_input_tokens: val
            .get("cached_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        cache_write_input_tokens: val
            .get("cache_write_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        output_tokens: val
            .get("output_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        reasoning_output_tokens: val
            .get("reasoning_output_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        total_cost_usd: None,
    }
}

fn parse_codex_item(item: &Value, is_completed: bool) -> Vec<AgentEvent> {
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("item")
        .to_string();
    let Some(kind) = item.get("type").and_then(Value::as_str) else {
        return vec![AgentEvent::RawDiagnostic {
            source: "codex.item.unknown".to_string(),
            payload: item.clone(),
        }];
    };

    match kind {
        "agent_message" => {
            let text = item
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            if is_completed {
                vec![AgentEvent::MessageCompleted { text }]
            } else {
                vec![AgentEvent::TextDelta { text }]
            }
        }
        "reasoning" => {
            let text = item
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            vec![AgentEvent::ReasoningDelta { text }]
        }
        "command_execution" => {
            let command = item
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let status = parse_status(item.get("status").and_then(Value::as_str));
            if !is_completed {
                vec![AgentEvent::ToolCallStarted {
                    call_id: id,
                    name: "command_execution".to_string(),
                    arguments: json!({ "command": command }),
                }]
            } else {
                let output = item
                    .get("aggregated_output")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let mut events = Vec::new();
                if status == ToolStatus::Declined {
                    events.push(AgentEvent::PermissionRequested {
                        action: command,
                        reason: Some(
                            "command execution declined by sandbox/approval policy".to_string(),
                        ),
                    });
                }
                events.push(AgentEvent::ToolCallCompleted {
                    call_id: id,
                    name: "command_execution".to_string(),
                    status,
                    output,
                    error: None,
                });
                events
            }
        }
        "file_change" => {
            let status = parse_status(item.get("status").and_then(Value::as_str));
            let changes = item
                .get("changes")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|entry| {
                            let path = entry.get("path").and_then(Value::as_str)?.to_string();
                            let kind = match entry.get("kind").and_then(Value::as_str) {
                                Some("add") => FileChangeKind::Add,
                                Some("delete") => FileChangeKind::Delete,
                                _ => FileChangeKind::Update,
                            };
                            Some(FileChange { path, kind })
                        })
                        .collect()
                })
                .unwrap_or_default();
            vec![AgentEvent::FileChanged { changes, status }]
        }
        "mcp_tool_call" => {
            let server = item.get("server").and_then(Value::as_str).unwrap_or("mcp");
            let tool = item.get("tool").and_then(Value::as_str).unwrap_or("call");
            let name = format!("{server}.{tool}");
            if !is_completed {
                vec![AgentEvent::ToolCallStarted {
                    call_id: id,
                    name,
                    arguments: item.get("arguments").cloned().unwrap_or(Value::Null),
                }]
            } else {
                let status = parse_status(item.get("status").and_then(Value::as_str));
                let error = item
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let output = item.get("result").map(ToString::to_string);
                vec![AgentEvent::ToolCallCompleted {
                    call_id: id,
                    name,
                    status,
                    output,
                    error,
                }]
            }
        }
        "web_search" => {
            let query = item
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if !is_completed {
                vec![AgentEvent::ToolCallStarted {
                    call_id: id,
                    name: "web_search".to_string(),
                    arguments: json!({ "query": query }),
                }]
            } else {
                vec![AgentEvent::ToolCallCompleted {
                    call_id: id,
                    name: "web_search".to_string(),
                    status: ToolStatus::Completed,
                    output: item.get("results").map(ToString::to_string),
                    error: None,
                }]
            }
        }
        "collab_tool_call" => {
            let tool = item.get("tool").and_then(Value::as_str).unwrap_or("collab");
            let name = format!("collab.{tool}");
            if !is_completed {
                vec![AgentEvent::ToolCallStarted {
                    call_id: id,
                    name,
                    arguments: item.clone(),
                }]
            } else {
                vec![AgentEvent::ToolCallCompleted {
                    call_id: id,
                    name,
                    status: parse_status(item.get("status").and_then(Value::as_str)),
                    output: item.get("agents_states").map(ToString::to_string),
                    error: None,
                }]
            }
        }
        "error" => {
            let message = item
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("codex item error")
                .to_string();
            emit_error_events(message, false)
        }
        _ => vec![AgentEvent::RawDiagnostic {
            source: format!("codex.item.{kind}"),
            payload: item.clone(),
        }],
    }
}

fn parse_status(raw: Option<&str>) -> ToolStatus {
    match raw {
        Some("in_progress") => ToolStatus::InProgress,
        Some("completed") => ToolStatus::Completed,
        Some("declined") => ToolStatus::Declined,
        Some("failed") => ToolStatus::Failed,
        _ => ToolStatus::Completed,
    }
}

fn emit_error_events(message: String, fatal: bool) -> Vec<AgentEvent> {
    let mut events = Vec::new();
    if let Some(rl) = detect_rate_limit(&message) {
        events.push(AgentEvent::RateLimitDetected {
            message: rl,
            retry_after_secs: None,
        });
    }
    events.push(AgentEvent::Error { message, fatal });
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_exec_and_resume_arguments_matching_codex_cli() {
        let mut req = TaskExecutionRequest::new("Fix tests", PathBuf::from("/repo"));
        req.model = Some("gpt-5.3-codex".to_string());
        req.reasoning_effort = Some(orchestra_agent_api::ReasoningEffort::Max);
        req.sandbox = SandboxPolicy::WorkspaceWrite;

        let args = CodexAdapter::build_exec_args(&req);
        assert_eq!(
            args,
            vec![
                "exec",
                "--json",
                "--skip-git-repo-check",
                "-C",
                "/repo",
                "--model",
                "gpt-5.3-codex",
                "-c",
                "model_reasoning_effort=xhigh",
                "--sandbox",
                "workspace-write",
                "Fix tests",
            ]
        );

        req.provider_session_id = Some("thread-123".to_string());
        let resume_args = CodexAdapter::build_exec_args(&req);
        assert!(resume_args.ends_with(&[
            "resume".to_string(),
            "thread-123".to_string(),
            "Fix tests".to_string()
        ]));
    }

    #[test]
    fn normalizes_real_codex_exec_jsonl_events() {
        let started = parse_codex_jsonl_line(r#"{"type":"thread.started","thread_id":"th_01"}"#);
        assert_eq!(
            started,
            vec![AgentEvent::SessionStarted {
                provider_session_id: "th_01".to_string(),
                model: None,
            }]
        );

        let msg = parse_codex_jsonl_line(
            r#"{"type":"item.completed","item":{"id":"item_1","type":"agent_message","text":"All tests pass"}}"#,
        );
        assert_eq!(
            msg,
            vec![AgentEvent::MessageCompleted {
                text: "All tests pass".to_string(),
            }]
        );

        let patch = parse_codex_jsonl_line(
            r#"{"type":"item.completed","item":{"id":"item_2","type":"file_change","status":"completed","changes":[{"path":"src/lib.rs","kind":"update"}]}}"#,
        );
        assert_eq!(
            patch,
            vec![AgentEvent::FileChanged {
                changes: vec![FileChange {
                    path: "src/lib.rs".to_string(),
                    kind: FileChangeKind::Update,
                }],
                status: ToolStatus::Completed,
            }]
        );

        let completed = parse_codex_jsonl_line(
            r#"{"type":"turn.completed","usage":{"input_tokens":120,"cached_input_tokens":20,"cache_write_input_tokens":0,"output_tokens":45,"reasoning_output_tokens":10}}"#,
        );
        assert_eq!(completed.len(), 2);
        assert!(matches!(completed[0], AgentEvent::UsageReported { .. }));
        assert!(matches!(completed[1], AgentEvent::TurnCompleted { .. }));
    }

    #[test]
    fn detects_rate_limit_in_turn_failed() {
        let events = parse_codex_jsonl_line(
            r#"{"type":"turn.failed","error":{"message":"HTTP 429 Too Many Requests: usage limit reached"}}"#,
        );
        assert!(matches!(events[0], AgentEvent::RateLimitDetected { .. }));
        assert!(matches!(events[1], AgentEvent::Error { fatal: true, .. }));
    }
}
