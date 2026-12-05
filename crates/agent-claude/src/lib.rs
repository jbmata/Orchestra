//! Adapter for the official Anthropic Claude Code CLI (`claude -p --output-format stream-json`).

use chrono::Utc;
use futures::future::BoxFuture;
use orchestra_agent_api::{
    AgentBackend, AgentCapabilities, AgentError, AuthStatus, CliAvailability, CreateSessionRequest,
    LoginInstruction, SandboxPolicy, SessionHandle, TaskEventSender, TaskExecutionRequest,
    TaskExecutionResult, detect_auth_failure, detect_rate_limit,
};
use orchestra_events::{
    AgentEvent, AgentKind, ExecutionState, FileChange, FileChangeKind, TokenUsage, ToolStatus,
};
use orchestra_executor::{
    ProcessSpec, StreamLine, resolve_binary, run_probe_command, run_streaming_channel,
};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const DEFAULT_BINARY: &str = "claude";
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Adapter invoking the official `claude` CLI binary in headless `stream-json` mode.
#[derive(Debug, Clone, Default)]
pub struct ClaudeAdapter {
    binary_override: Option<PathBuf>,
}

impl ClaudeAdapter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_binary(path: PathBuf) -> Self {
        Self {
            binary_override: Some(path),
        }
    }

    fn resolve_exe(&self) -> Option<PathBuf> {
        resolve_binary(DEFAULT_BINARY, self.binary_override.as_deref())
    }

    /// Build official CLI arguments for headless streaming JSON mode.
    pub fn build_exec_args(request: &TaskExecutionRequest) -> Vec<String> {
        let mut args = Vec::new();

        if let Some(session_id) = &request.provider_session_id {
            args.push("--resume".to_string());
            args.push(session_id.clone());
        }

        args.push("-p".to_string());
        if !request.prompt.contains('\n') && !request.prompt.contains('\r') {
            args.push(request.prompt.clone());
        }
        args.push("--output-format".to_string());
        args.push("stream-json".to_string());
        args.push("--verbose".to_string());
        args.push("--include-partial-messages".to_string());

        if let Some(model) = &request.model {
            args.push("--model".to_string());
            args.push(model.clone());
        }

        if let Some(effort) = request.reasoning_effort {
            args.push("--effort".to_string());
            args.push(effort.to_string());
        }

        match request.sandbox {
            SandboxPolicy::ReadOnly => {
                args.push("--permission-mode".to_string());
                args.push("plan".to_string());
            }
            SandboxPolicy::WorkspaceWrite => {
                args.push("--permission-mode".to_string());
                args.push("acceptEdits".to_string());
            }
            SandboxPolicy::FullAccess => {
                args.push("--permission-mode".to_string());
                args.push("bypassPermissions".to_string());
            }
            SandboxPolicy::ProviderDefault => {}
        }

        args.extend(request.extra_args.iter().cloned());
        args
    }
}

impl AgentBackend for ClaudeAdapter {
    fn kind(&self) -> AgentKind {
        AgentKind::Claude
    }

    fn display_name(&self) -> &str {
        "Anthropic Claude Code CLI"
    }

    fn detect(&self) -> BoxFuture<'_, Result<CliAvailability, AgentError>> {
        Box::pin(async move {
            let Some(path) = self.resolve_exe() else {
                return Ok(CliAvailability::missing(
                    "Executable 'claude' not found in PATH",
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
                    reason: Some("claude CLI is not installed".to_string()),
                });
            };

            match run_probe_command(&path, &["auth", "status"], PROBE_TIMEOUT).await {
                Ok(out) => Ok(parse_claude_auth_status(
                    out.exit_code,
                    &out.stdout,
                    &out.stderr,
                )),
                Err(err) => Ok(AuthStatus::Unknown {
                    reason: format!("failed to probe claude auth status: {err}"),
                }),
            }
        })
    }

    fn login_instruction(&self) -> LoginInstruction {
        LoginInstruction {
            command: DEFAULT_BINARY.to_string(),
            args: vec!["auth".to_string(), "login".to_string()],
            description: "Run `claude auth login` to authenticate with your Anthropic account."
                .to_string(),
        }
    }

    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities {
            streaming_deltas: true,
            session_resume: true,
            tool_use: true,
            file_editing: true,
            mcp_support: true,
            // Permission modes do not enable or verify the CLI's OS sandbox.
            native_sandbox: false,
            auth_check_supported: true,
            known_models: vec![
                "claude-sonnet-4-5".to_string(),
                "claude-opus-4-1".to_string(),
                "claude-haiku-3-5".to_string(),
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
                agent: AgentKind::Claude,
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
                    agent: AgentKind::Claude,
                    session_id,
                    reason: "session id cannot be empty".to_string(),
                });
            }
            Ok(SessionHandle {
                internal_id: Uuid::new_v4(),
                agent: AgentKind::Claude,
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
            if request.require_os_sandbox {
                return Err(AgentError::UnsupportedSandbox {
                    agent: AgentKind::Claude,
                    policy: request.sandbox,
                    reason: "Orchestra does not enable or verify Claude Code's OS sandbox; permission modes alone do not guarantee isolation".to_string(),
                });
            }

            let Some(program) = self.resolve_exe() else {
                return Err(AgentError::CliNotFound {
                    agent: AgentKind::Claude,
                    binary: DEFAULT_BINARY.to_string(),
                });
            };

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
            let mut streamed_text = String::new();
            let mut final_text: Option<String> = None;
            let mut usage: Option<TokenUsage> = None;
            let mut rate_limit_msg: Option<String> = None;
            let mut auth_failed = false;
            let mut fatal_error: Option<String> = None;
            let mut last_error: Option<String> = None;

            let consume_fut = async {
                while let Some(chunk) = line_rx.recv().await {
                    match chunk {
                        StreamLine::Stdout(line) => {
                            for ev in parse_claude_jsonl_line(&line) {
                                match &ev {
                                    AgentEvent::SessionStarted {
                                        provider_session_id: sid,
                                        ..
                                    } => {
                                        provider_session_id = Some(sid.clone());
                                    }
                                    AgentEvent::TextDelta { text } => {
                                        streamed_text.push_str(text);
                                    }
                                    AgentEvent::MessageCompleted { text } => {
                                        final_text = Some(text.clone());
                                    }
                                    AgentEvent::TurnCompleted {
                                        final_text: Some(ft),
                                        usage: u,
                                        ..
                                    } => {
                                        final_text = Some(ft.clone());
                                        if u.is_some() {
                                            usage = u.clone();
                                        }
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
                agent: AgentKind::Claude,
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
                    agent: AgentKind::Claude,
                });
            }

            if output.timed_out {
                let _ = event_tx.try_send(AgentEvent::ExecutionStateChanged {
                    state: ExecutionState::Failed,
                });
                return Err(AgentError::Timeout {
                    agent: AgentKind::Claude,
                    timeout_secs: request.timeout_secs.unwrap_or(0),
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
                    agent: AgentKind::Claude,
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
                    agent: AgentKind::Claude,
                    reason: last_error
                        .or_else(|| output.stderr_lines.last().cloned())
                        .unwrap_or_else(|| {
                            "Claude CLI reported an authentication error".to_string()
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
                    agent: AgentKind::Claude,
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
                    .unwrap_or_else(|| "claude CLI exited with non-zero status".to_string());
                event_tx
                    .send(AgentEvent::ExecutionStateChanged {
                        state: ExecutionState::Failed,
                    })
                    .await?;
                return Err(AgentError::ExecutionFailed {
                    agent: AgentKind::Claude,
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
                agent: AgentKind::Claude,
                provider_session_id,
                final_text: final_text.unwrap_or(streamed_text),
                usage,
                duration_ms: output.duration_ms,
                exit_code: output.exit_code,
                rate_limited: false,
                cancelled: false,
            })
        })
    }
}

/// Parse `claude auth status` JSON output and exit status.
pub fn parse_claude_auth_status(exit_code: i32, stdout: &str, stderr: &str) -> AuthStatus {
    if let Ok(json) = serde_json::from_str::<Value>(stdout) {
        let logged_in = json
            .get("loggedIn")
            .or_else(|| json.get("logged_in"))
            .or_else(|| json.get("authenticated"))
            .and_then(Value::as_bool);
        let method = json
            .get("authMethod")
            .or_else(|| json.get("auth_method"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let account = json
            .get("email")
            .or_else(|| json.get("account"))
            .and_then(Value::as_str)
            .map(str::to_string);

        match logged_in {
            Some(true) => {
                return AuthStatus::Authenticated { method, account };
            }
            Some(false) => {
                return AuthStatus::Unauthenticated {
                    reason: Some("claude auth status reported loggedIn=false".to_string()),
                };
            }
            None => {}
        }
    }

    if exit_code == 0 {
        AuthStatus::Authenticated {
            method: Some("claude_account".to_string()),
            account: None,
        }
    } else if exit_code == 1 {
        let reason = if !stderr.is_empty() {
            stderr.to_string()
        } else if !stdout.is_empty() {
            stdout.to_string()
        } else {
            "Not logged in".to_string()
        };
        AuthStatus::Unauthenticated {
            reason: Some(reason),
        }
    } else {
        AuthStatus::Unknown {
            reason: format!("claude auth status exited with code {exit_code}"),
        }
    }
}

/// Pure parser that normalizes one JSONL line emitted by `claude -p --output-format stream-json`.
pub fn parse_claude_jsonl_line(line: &str) -> Vec<AgentEvent> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return vec![AgentEvent::RawDiagnostic {
            source: "claude.stdout".to_string(),
            payload: Value::String(trimmed.to_string()),
        }];
    };

    let Some(event_type) = val.get("type").and_then(Value::as_str) else {
        return vec![AgentEvent::RawDiagnostic {
            source: "claude.unknown".to_string(),
            payload: val,
        }];
    };

    match event_type {
        "system" => {
            if val.get("subtype").and_then(Value::as_str) == Some("init")
                && let Some(sid) = val.get("session_id").and_then(Value::as_str)
            {
                let model = val.get("model").and_then(Value::as_str).map(str::to_string);
                return vec![
                    AgentEvent::SessionStarted {
                        provider_session_id: sid.to_string(),
                        model,
                    },
                    AgentEvent::TurnStarted,
                ];
            }
            vec![AgentEvent::RawDiagnostic {
                source: "claude.system".to_string(),
                payload: val,
            }]
        }
        "stream_event" => parse_claude_stream_event(val.get("event").unwrap_or(&Value::Null)),
        "assistant" => parse_claude_assistant_message(&val),
        "user" => parse_claude_user_message(&val),
        "result" => parse_claude_result(&val),
        "error" => {
            let message = val
                .pointer("/error/message")
                .or_else(|| val.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("claude stream error")
                .to_string();
            emit_error_events(message, true)
        }
        _ => vec![AgentEvent::RawDiagnostic {
            source: format!("claude.{event_type}"),
            payload: val,
        }],
    }
}

fn parse_claude_stream_event(ev: &Value) -> Vec<AgentEvent> {
    let Some(ev_type) = ev.get("type").and_then(Value::as_str) else {
        return Vec::new();
    };
    match ev_type {
        "message_start" => vec![AgentEvent::TurnStarted],
        "content_block_start" => {
            if let Some(block) = ev.get("content_block")
                && block.get("type").and_then(Value::as_str) == Some("tool_use")
            {
                let call_id = block
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_string();
                let name = block
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown_tool")
                    .to_string();
                let arguments = block.get("input").cloned().unwrap_or(Value::Null);
                return vec![AgentEvent::ToolCallStarted {
                    call_id,
                    name,
                    arguments,
                }];
            }
            Vec::new()
        }
        "content_block_delta" => {
            let Some(delta) = ev.get("delta") else {
                return Vec::new();
            };
            match delta.get("type").and_then(Value::as_str) {
                Some("text_delta") => delta
                    .get("text")
                    .and_then(Value::as_str)
                    .map(|text| {
                        vec![AgentEvent::TextDelta {
                            text: text.to_string(),
                        }]
                    })
                    .unwrap_or_default(),
                Some("thinking_delta") => delta
                    .get("thinking")
                    .or_else(|| delta.get("text"))
                    .and_then(Value::as_str)
                    .map(|text| {
                        vec![AgentEvent::ReasoningDelta {
                            text: text.to_string(),
                        }]
                    })
                    .unwrap_or_default(),
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

fn parse_claude_assistant_message(val: &Value) -> Vec<AgentEvent> {
    let mut events = Vec::new();
    let Some(blocks) = val.pointer("/message/content").and_then(Value::as_array) else {
        return events;
    };

    let mut text_parts = Vec::new();
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(text) = block.get("text").and_then(Value::as_str) {
                    text_parts.push(text);
                }
            }
            Some("thinking") => {
                if let Some(thinking) = block.get("thinking").and_then(Value::as_str) {
                    events.push(AgentEvent::ReasoningDelta {
                        text: thinking.to_string(),
                    });
                }
            }
            Some("tool_use") => {
                let call_id = block
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_string();
                let name = block
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown_tool")
                    .to_string();
                let input = block.get("input").cloned().unwrap_or(Value::Null);

                if matches!(name.as_str(), "Edit" | "Write" | "MultiEdit")
                    && let Some(path) = input
                        .get("file_path")
                        .or_else(|| input.get("path"))
                        .and_then(Value::as_str)
                {
                    let kind = if name == "Write" {
                        FileChangeKind::Add
                    } else {
                        FileChangeKind::Update
                    };
                    events.push(AgentEvent::FileChanged {
                        changes: vec![FileChange {
                            path: path.to_string(),
                            kind,
                        }],
                        status: ToolStatus::InProgress,
                    });
                }

                events.push(AgentEvent::ToolCallStarted {
                    call_id,
                    name,
                    arguments: input,
                });
            }
            _ => {}
        }
    }

    if !text_parts.is_empty() {
        events.push(AgentEvent::MessageCompleted {
            text: text_parts.join(""),
        });
    }
    events
}

fn parse_claude_user_message(val: &Value) -> Vec<AgentEvent> {
    let mut events = Vec::new();
    let Some(blocks) = val.pointer("/message/content").and_then(Value::as_array) else {
        return events;
    };
    for block in blocks {
        if block.get("type").and_then(Value::as_str) == Some("tool_result") {
            let call_id = block
                .get("tool_use_id")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_string();
            let is_error = block
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let content = block.get("content").map(|c| match c {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            });
            events.push(AgentEvent::ToolCallCompleted {
                call_id,
                name: "tool_result".to_string(),
                status: if is_error {
                    ToolStatus::Failed
                } else {
                    ToolStatus::Completed
                },
                output: if is_error { None } else { content.clone() },
                error: if is_error { content } else { None },
            });
        }
    }
    events
}

fn parse_claude_result(val: &Value) -> Vec<AgentEvent> {
    let subtype = val
        .get("subtype")
        .and_then(Value::as_str)
        .unwrap_or("success");
    let is_error = val
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || subtype.starts_with("error");

    if is_error {
        let message = val
            .get("result")
            .or_else(|| val.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("claude execution failed")
            .to_string();
        return emit_error_events(message, true);
    }

    let cost = val
        .get("total_cost_usd")
        .or_else(|| val.get("cost"))
        .and_then(Value::as_f64);
    let usage = val.get("usage").map(|u| TokenUsage {
        input_tokens: u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
        cached_input_tokens: u
            .get("cache_read_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        cache_write_input_tokens: u
            .get("cache_creation_input_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        output_tokens: u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0),
        reasoning_output_tokens: 0,
        total_cost_usd: cost,
    });
    let duration_ms = val.get("duration_ms").and_then(Value::as_u64);
    let final_text = val
        .get("result")
        .and_then(Value::as_str)
        .map(str::to_string);

    let mut out = Vec::new();
    if let Some(sid) = val.get("session_id").and_then(Value::as_str) {
        out.push(AgentEvent::SessionStarted {
            provider_session_id: sid.to_string(),
            model: None,
        });
    }
    if let Some(u) = &usage {
        out.push(AgentEvent::UsageReported { usage: u.clone() });
    }
    out.push(AgentEvent::TurnCompleted {
        final_text,
        usage,
        duration_ms,
    });
    out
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
    fn builds_headless_stream_json_and_resume_args() {
        let mut req = TaskExecutionRequest::new("Refactor auth", PathBuf::from("/repo"));
        req.model = Some("claude-sonnet-4-5".to_string());
        req.reasoning_effort = Some(orchestra_agent_api::ReasoningEffort::High);
        req.sandbox = SandboxPolicy::ReadOnly;
        req.provider_session_id = Some("sess-claude-9".to_string());

        let args = ClaudeAdapter::build_exec_args(&req);
        assert_eq!(
            args,
            vec![
                "--resume",
                "sess-claude-9",
                "-p",
                "Refactor auth",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "--model",
                "claude-sonnet-4-5",
                "--effort",
                "high",
                "--permission-mode",
                "plan",
            ]
        );
    }

    #[test]
    fn normalizes_claude_stream_json_events() {
        let init = parse_claude_jsonl_line(
            r#"{"type":"system","subtype":"init","session_id":"c_123","model":"claude-sonnet-4-5"}"#,
        );
        assert_eq!(init.len(), 2);
        assert!(matches!(
            &init[0],
            AgentEvent::SessionStarted {
                provider_session_id,
                ..
            } if provider_session_id == "c_123"
        ));

        let delta = parse_claude_jsonl_line(
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hello "}}}"#,
        );
        assert_eq!(
            delta,
            vec![AgentEvent::TextDelta {
                text: "Hello ".to_string(),
            }]
        );

        let result = parse_claude_jsonl_line(
            r#"{"type":"result","subtype":"success","result":"Hello world","session_id":"c_123","duration_ms":850,"total_cost_usd":0.01,"usage":{"input_tokens":50,"output_tokens":12}}"#,
        );
        assert!(result
            .iter()
            .any(|e| matches!(e, AgentEvent::TurnCompleted { final_text: Some(t), .. } if t == "Hello world")));
    }

    #[test]
    fn parses_claude_auth_status_json() {
        let ok = parse_claude_auth_status(
            0,
            r#"{"loggedIn":true,"authMethod":"claude.ai","email":"dev@example.com"}"#,
            "",
        );
        assert_eq!(
            ok,
            AuthStatus::Authenticated {
                method: Some("claude.ai".to_string()),
                account: Some("dev@example.com".to_string()),
            }
        );

        let unauth = parse_claude_auth_status(1, r#"{"loggedIn":false}"#, "");
        assert!(unauth.is_unauthenticated());
    }
}
