//! Adapter for the official Google Antigravity CLI (`agy -p --output-format stream-json`).
//!
//! Wire format taken from the official documentation (antigravity.google/docs/cli/headless and
//! /cli/reference, read 2026-11-25), not yet from a captured run: NDJSON lines keyed by
//! `"event"` (`init`, `step_update`, `result`). Headless runs use the credentials cached by an
//! interactive `agy` sign-in; there is no documented non-interactive auth-status command.
//!
//! Google's Antigravity FAQ states that wrapping `agy` inside third-party applications is not
//! supported under consumer plans. The user chose to integrate it for personal use
//! (Vault decision 2026-11-25-antigravity-cli-proveedor).

use chrono::Utc;
use futures::future::BoxFuture;
use orchestra_agent_api::{
    AgentBackend, AgentCapabilities, AgentError, AuthStatus, CliAvailability, CreateSessionRequest,
    LoginInstruction, SandboxPolicy, SessionHandle, TaskEventSender, TaskExecutionRequest,
    TaskExecutionResult, detect_auth_failure, detect_rate_limit, strip_ansi,
};
use orchestra_events::{AgentEvent, AgentKind, ExecutionState, TokenUsage, ToolStatus};
use orchestra_executor::{
    ProcessSpec, StreamLine, resolve_binary, run_probe_command, run_streaming_channel,
};
use serde_json::Value;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const DEFAULT_BINARY: &str = "agy";
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// Windows limits a command line to 32 767 characters; the prompt travels as an argument.
const MAX_PROMPT_CHARS: usize = 30_000;
const SOURCE: &str = "antigravity";

/// Adapter invoking the official `agy` binary in headless print mode.
#[derive(Debug, Clone, Default)]
pub struct AntigravityAdapter {
    binary_override: Option<PathBuf>,
}

impl AntigravityAdapter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_binary(path: PathBuf) -> Self {
        Self {
            binary_override: Some(path),
        }
    }

    fn resolve_exe(&self) -> Option<PathBuf> {
        if let Some(found) = resolve_binary(DEFAULT_BINARY, self.binary_override.as_deref()) {
            return Some(found);
        }
        if self.binary_override.is_some() {
            return None;
        }
        // The official Windows installer puts agy in %LOCALAPPDATA%\agy\bin; a process started
        // before the installer updated PATH would not see it there.
        std::env::var_os("LOCALAPPDATA")
            .map(|base| PathBuf::from(base).join("agy").join("bin").join("agy.exe"))
            .filter(|path| path.exists())
    }

    /// Official CLI arguments for one headless turn.
    ///
    /// The stdin pipe is left closed (`agy` waits forever on an open one, according to a
    /// third-party report), so the prompt goes as the `-p` value.
    pub fn build_exec_args(request: &TaskExecutionRequest) -> Vec<String> {
        let mut args = vec![
            "-p".to_string(),
            request.prompt.clone(),
            "--output-format".to_string(),
            "stream-json".to_string(),
        ];
        if let Some(conversation) = &request.provider_session_id {
            args.push("--conversation".to_string());
            args.push(conversation.clone());
        }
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
                args.push("--mode".to_string());
                args.push("plan".to_string());
            }
            SandboxPolicy::WorkspaceWrite => {
                args.push("--mode".to_string());
                args.push("accept-edits".to_string());
            }
            SandboxPolicy::FullAccess => {
                args.push("--dangerously-skip-permissions".to_string());
            }
            // agy picks its own mode (`auto` where available since v1.5.7).
            SandboxPolicy::ProviderDefault => {}
        }
        args.extend(request.extra_args.iter().cloned());
        args
    }
}

/// Parser state across lines: which tool steps were already announced.
#[derive(Debug, Default)]
pub struct AgyParseState {
    started_tools: HashSet<i64>,
}

/// Normalize one NDJSON line of `agy --output-format stream-json`.
/// Non-JSON lines yield no events.
pub fn parse_agy_line(line: &str, state: &mut AgyParseState) -> Vec<AgentEvent> {
    let Ok(value) = serde_json::from_str::<Value>(line.trim()) else {
        return Vec::new();
    };
    match value.get("event").and_then(Value::as_str) {
        Some("init") => {
            let Some(conversation) = value.get("conversation_id").and_then(Value::as_str) else {
                return Vec::new();
            };
            let model = value
                .pointer("/init/model")
                .and_then(Value::as_str)
                .map(str::to_string);
            vec![
                AgentEvent::SessionStarted {
                    provider_session_id: conversation.to_string(),
                    model,
                },
                AgentEvent::TurnStarted,
            ]
        }
        Some("step_update") => {
            let Some(step) = value.get("step_update") else {
                return Vec::new();
            };
            parse_step(step, state)
        }
        Some("result") => {
            let Some(result) = value.get("result") else {
                return Vec::new();
            };
            parse_result(result)
        }
        _ => vec![AgentEvent::RawDiagnostic {
            source: SOURCE.to_string(),
            payload: value,
        }],
    }
}

fn parse_step(step: &Value, state: &mut AgyParseState) -> Vec<AgentEvent> {
    let done = step.get("state").and_then(Value::as_str) == Some("DONE");
    match step.get("step_type").and_then(Value::as_str) {
        Some("agent_response") => step
            .get("text_delta")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(|t| {
                vec![AgentEvent::TextDelta {
                    text: t.to_string(),
                }]
            })
            .unwrap_or_default(),
        Some("tool") => {
            let index = step.get("step_index").and_then(Value::as_i64).unwrap_or(-1);
            let info = step.get("tool_info");
            let name = step
                .get("tool_name")
                .and_then(Value::as_str)
                .or_else(|| info.and_then(|i| i.get("name")).and_then(Value::as_str))
                .unwrap_or("tool")
                .to_string();
            let call_id = format!("step-{index}");
            let mut events = Vec::new();
            if state.started_tools.insert(index) {
                events.push(AgentEvent::ToolCallStarted {
                    call_id: call_id.clone(),
                    name: name.clone(),
                    arguments: info
                        .and_then(|i| i.get("parameters"))
                        .cloned()
                        .unwrap_or(Value::Null),
                });
            }
            if done {
                let error = info
                    .and_then(|i| i.get("error"))
                    .filter(|e| !e.is_null())
                    .map(|e| {
                        e.get("message")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| e.to_string())
                    });
                let output = info.and_then(|i| i.get("output")).and_then(|o| match o {
                    Value::Null => None,
                    Value::String(s) => Some(s.clone()),
                    other => Some(other.to_string()),
                });
                events.push(AgentEvent::ToolCallCompleted {
                    call_id,
                    name,
                    status: if error.is_some() {
                        ToolStatus::Failed
                    } else {
                        ToolStatus::Completed
                    },
                    output,
                    error,
                });
            }
            events
        }
        _ => Vec::new(),
    }
}

fn parse_usage(usage: &Value) -> TokenUsage {
    let field = |name: &str| usage.get(name).and_then(Value::as_u64).unwrap_or(0);
    TokenUsage {
        input_tokens: field("input_tokens"),
        cached_input_tokens: field("cache_read_tokens"),
        cache_write_input_tokens: 0,
        output_tokens: field("output_tokens"),
        reasoning_output_tokens: field("thinking_tokens"),
        total_cost_usd: None,
    }
}

fn parse_result(result: &Value) -> Vec<AgentEvent> {
    let status = result
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("UNKNOWN");
    let usage = result.get("usage").map(parse_usage);
    let duration_ms = result
        .get("duration_seconds")
        .and_then(Value::as_f64)
        .map(|s| (s * 1000.0).round() as u64);
    match status {
        "SUCCESS" => {
            let text = result
                .get("response")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let mut events = vec![AgentEvent::MessageCompleted { text: text.clone() }];
            if let Some(u) = &usage {
                events.push(AgentEvent::UsageReported { usage: u.clone() });
            }
            events.push(AgentEvent::TurnCompleted {
                final_text: Some(text),
                usage,
                duration_ms,
            });
            events
        }
        "CANCELED" | "INTERRUPTED" => vec![AgentEvent::TurnCancelled {
            reason: Some(format!("agy reported {status}")),
        }],
        _ => {
            let message = result
                .get("error")
                .and_then(|e| {
                    e.as_str()
                        .map(str::to_string)
                        .or_else(|| Some(e.to_string()))
                })
                .filter(|m| !m.is_empty() && m != "null")
                .unwrap_or_else(|| format!("agy run ended with status {status}"));
            let mut events = Vec::new();
            if let Some(rate) = detect_rate_limit(&message) {
                events.push(AgentEvent::RateLimitDetected {
                    message: rate,
                    retry_after_secs: None,
                });
            }
            events.push(AgentEvent::Error {
                message,
                fatal: true,
            });
            events
        }
    }
}

/// Whether a stderr line says the CLI has no cached sign-in.
pub fn is_auth_required(text: &str) -> bool {
    let lower = strip_ansi(text).to_ascii_lowercase();
    lower.contains("authentication required") || detect_auth_failure(&lower)
}

fn meaningful_stderr(lines: &[String]) -> Option<String> {
    let kept: Vec<String> = lines
        .iter()
        .map(|l| strip_ansi(l).trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    (!kept.is_empty()).then(|| kept.join("\n"))
}

impl AgentBackend for AntigravityAdapter {
    fn kind(&self) -> AgentKind {
        AgentKind::Antigravity
    }

    fn display_name(&self) -> &str {
        "Google Antigravity CLI"
    }

    fn detect(&self) -> BoxFuture<'_, Result<CliAvailability, AgentError>> {
        Box::pin(async move {
            let Some(path) = self.resolve_exe() else {
                return Ok(CliAvailability::missing(
                    "Executable 'agy' not found in PATH or %LOCALAPPDATA%\\agy\\bin",
                ));
            };
            let version = match run_probe_command(&path, &["--version"], PROBE_TIMEOUT).await {
                Ok(out) if out.exit_code == 0 => {
                    let text = if !out.stdout.is_empty() {
                        out.stdout
                    } else {
                        out.stderr
                    };
                    text.lines()
                        .next()
                        .map(|s| strip_ansi(s).trim().to_string())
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
            if self.resolve_exe().is_none() {
                return Ok(AuthStatus::Unauthenticated {
                    reason: Some("agy is not installed".to_string()),
                });
            }
            // No documented non-interactive auth check; credentials live in the OS keyring and
            // are never read by Orchestra. A missing sign-in surfaces when a task runs.
            Ok(AuthStatus::Unknown {
                reason: "Antigravity CLI keeps its Google sign-in in the system keyring; run `agy` and sign in if a task reports 'authentication required'".to_string(),
            })
        })
    }

    fn login_instruction(&self) -> LoginInstruction {
        LoginInstruction {
            command: DEFAULT_BINARY.to_string(),
            args: Vec::new(),
            description: "Run `agy` interactively and choose Google sign-in; headless runs reuse that cached sign-in.".to_string(),
        }
    }

    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities {
            streaming_deltas: true,
            session_resume: true,
            tool_use: true,
            file_editing: true,
            mcp_support: true,
            // `--sandbox` exists for terminal commands, but Orchestra does not enable or verify it.
            native_sandbox: false,
            auth_check_supported: false,
            known_models: Vec::new(),
        }
    }

    fn create_session(
        &self,
        request: CreateSessionRequest,
    ) -> BoxFuture<'_, Result<SessionHandle, AgentError>> {
        Box::pin(async move {
            Ok(SessionHandle {
                internal_id: Uuid::new_v4(),
                agent: AgentKind::Antigravity,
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
                    agent: AgentKind::Antigravity,
                    session_id,
                    reason: "conversation id cannot be empty".to_string(),
                });
            }
            Ok(SessionHandle {
                internal_id: Uuid::new_v4(),
                agent: AgentKind::Antigravity,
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
            let agent = AgentKind::Antigravity;
            if request.require_os_sandbox {
                return Err(AgentError::UnsupportedSandbox {
                    agent,
                    policy: request.sandbox,
                    reason: "Orchestra does not enable or verify agy's terminal sandbox"
                        .to_string(),
                });
            }
            if request.prompt.chars().count() > MAX_PROMPT_CHARS {
                return Err(AgentError::ExecutionFailed {
                    agent,
                    exit_code: None,
                    message: format!(
                        "prompt too long for agy on Windows ({} characters, limit {MAX_PROMPT_CHARS})",
                        request.prompt.chars().count()
                    ),
                });
            }
            let Some(program) = self.resolve_exe() else {
                return Err(AgentError::CliNotFound {
                    agent,
                    binary: DEFAULT_BINARY.to_string(),
                });
            };

            let event_tx = TaskEventSender::new(
                event_tx,
                agent.clone(),
                cancel.clone(),
                request.timeout_secs,
            );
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
            spec.timeout = event_tx.remaining_timeout();

            let (line_tx, mut line_rx) = mpsc::channel::<StreamLine>(256);
            let run_fut = run_streaming_channel(spec, cancel.clone(), line_tx);

            let mut parse_state = AgyParseState::default();
            let mut provider_session_id = request.provider_session_id.clone();
            let mut final_text: Option<String> = None;
            let mut streamed = String::new();
            let mut usage: Option<TokenUsage> = None;
            let mut saw_result = false;
            let mut result_error: Option<String> = None;
            let mut reported_cancel = false;
            let mut rate_limit_msg: Option<String> = None;
            let mut auth_failed = false;

            let consume_fut = async {
                while let Some(chunk) = line_rx.recv().await {
                    match chunk {
                        StreamLine::Stdout(line) => {
                            for ev in parse_agy_line(&line, &mut parse_state) {
                                match &ev {
                                    AgentEvent::SessionStarted {
                                        provider_session_id: id,
                                        ..
                                    } => provider_session_id = Some(id.clone()),
                                    AgentEvent::TextDelta { text } => streamed.push_str(text),
                                    AgentEvent::MessageCompleted { text } => {
                                        saw_result = true;
                                        final_text = Some(text.clone());
                                    }
                                    AgentEvent::UsageReported { usage: u } => {
                                        usage = Some(u.clone())
                                    }
                                    AgentEvent::RateLimitDetected { message, .. } => {
                                        rate_limit_msg = Some(message.clone());
                                    }
                                    AgentEvent::Error { message, .. } => {
                                        saw_result = true;
                                        if is_auth_required(message) {
                                            auth_failed = true;
                                        }
                                        result_error = Some(message.clone());
                                    }
                                    AgentEvent::TurnCancelled { .. } => {
                                        saw_result = true;
                                        reported_cancel = true;
                                    }
                                    _ => {}
                                }
                                event_tx.send(ev).await?;
                            }
                        }
                        StreamLine::Stderr(line) => {
                            if is_auth_required(&line) {
                                auth_failed = true;
                            }
                            if let Some(msg) = detect_rate_limit(&line) {
                                rate_limit_msg = Some(msg.clone());
                                event_tx
                                    .send(AgentEvent::RateLimitDetected {
                                        message: msg,
                                        retry_after_secs: None,
                                    })
                                    .await?;
                            }
                            // Headless runs soft-deny actions they cannot get approved and say so
                            // on stderr; surface those notices.
                            let clean = strip_ansi(&line);
                            if clean.to_ascii_lowercase().contains("denied") {
                                event_tx
                                    .send(AgentEvent::PermissionRequested {
                                        action: clean.trim().to_string(),
                                        reason: Some("denied by agy permission policy".to_string()),
                                    })
                                    .await?;
                            }
                        }
                    }
                }
                Ok::<(), AgentError>(())
            };

            let (run_res, consume_res) = tokio::join!(run_fut, consume_fut);
            let output = run_res.map_err(|err| AgentError::ExecutionFailed {
                agent: agent.clone(),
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
                return Err(AgentError::Cancelled { agent });
            }
            if output.timed_out {
                let _ = event_tx.try_send(AgentEvent::ExecutionStateChanged {
                    state: ExecutionState::Failed,
                });
                return Err(AgentError::Timeout {
                    agent,
                    timeout_secs: request.timeout_secs.unwrap_or(0),
                });
            }
            consume_res?;

            let failure = if let Some(message) = rate_limit_msg {
                Some(AgentError::RateLimited {
                    agent: agent.clone(),
                    message,
                    retry_after_secs: None,
                })
            } else if auth_failed {
                Some(AgentError::NotAuthenticated {
                    agent: agent.clone(),
                    reason: "Antigravity CLI is not signed in: run `agy` once (Login button in the desktop app) and sign in with Google".to_string(),
                })
            } else if let Some(message) = result_error {
                Some(AgentError::ExecutionFailed {
                    agent: agent.clone(),
                    exit_code: Some(output.exit_code),
                    message,
                })
            } else if reported_cancel {
                Some(AgentError::Cancelled {
                    agent: agent.clone(),
                })
            } else if !saw_result {
                // A run that prints nothing must not pass for success: a third-party report
                // (google-antigravity/antigravity-cli#76) describes agy staying silent on Windows
                // when stdout is a pipe, even after errors such as quota exhaustion.
                let detail = meaningful_stderr(&output.stderr_lines).unwrap_or_else(|| {
                    "agy printed no result; on Windows this matches a reported issue with piped output (google-antigravity/antigravity-cli#76)".to_string()
                });
                Some(AgentError::ExecutionFailed {
                    agent: agent.clone(),
                    exit_code: Some(output.exit_code),
                    message: detail,
                })
            } else if output.exit_code != 0 {
                Some(AgentError::ExecutionFailed {
                    agent: agent.clone(),
                    exit_code: Some(output.exit_code),
                    message: meaningful_stderr(&output.stderr_lines)
                        .unwrap_or_else(|| "agy exited with non-zero status".to_string()),
                })
            } else {
                None
            };

            if let Some(err) = failure {
                let _ = event_tx.try_send(AgentEvent::ExecutionStateChanged {
                    state: ExecutionState::Failed,
                });
                return Err(err);
            }

            event_tx
                .send(AgentEvent::ExecutionStateChanged {
                    state: ExecutionState::Completed,
                })
                .await?;
            Ok(TaskExecutionResult {
                task_id: request.task_id,
                agent,
                provider_session_id,
                final_text: final_text.filter(|t| !t.is_empty()).unwrap_or(streamed),
                usage,
                duration_ms: output.duration_ms,
                exit_code: output.exit_code,
                rate_limited: false,
                cancelled: false,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse_all(lines: &[Value]) -> Vec<AgentEvent> {
        let mut state = AgyParseState::default();
        lines
            .iter()
            .flat_map(|l| parse_agy_line(&l.to_string(), &mut state))
            .collect()
    }

    #[test]
    fn builds_headless_args_with_modes_and_resume() {
        let mut req = TaskExecutionRequest::new("Explica el repo", PathBuf::from("/repo"));
        req.sandbox = SandboxPolicy::ReadOnly;
        let args = AntigravityAdapter::build_exec_args(&req);
        assert_eq!(
            args,
            [
                "-p",
                "Explica el repo",
                "--output-format",
                "stream-json",
                "--mode",
                "plan"
            ]
        );

        req.sandbox = SandboxPolicy::WorkspaceWrite;
        req.provider_session_id = Some("conv-7".to_string());
        req.model = Some("gemini-3-pro".to_string());
        req.reasoning_effort = Some(orchestra_agent_api::ReasoningEffort::Medium);
        let args = AntigravityAdapter::build_exec_args(&req);
        assert!(args.windows(2).any(|w| w == ["--conversation", "conv-7"]));
        assert!(args.windows(2).any(|w| w == ["--model", "gemini-3-pro"]));
        assert!(args.windows(2).any(|w| w == ["--effort", "medium"]));
        assert!(args.windows(2).any(|w| w == ["--mode", "accept-edits"]));

        req.sandbox = SandboxPolicy::FullAccess;
        assert!(
            AntigravityAdapter::build_exec_args(&req)
                .contains(&"--dangerously-skip-permissions".to_string())
        );
    }

    #[test]
    fn normalizes_documented_stream_json_events() {
        let events = parse_all(&[
            json!({"event":"init","conversation_id":"conv-1","init":{"cwd":"/repo","tools":["run_command"],"permission_mode":"request-review"}}),
            json!({"event":"step_update","step_update":{"conversation_id":"conv-1","step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"Ho"}}),
            json!({"event":"step_update","step_update":{"conversation_id":"conv-1","step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"la"}}),
            json!({"event":"step_update","step_update":{"conversation_id":"conv-1","step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"cargo test"}}}}),
            json!({"event":"step_update","step_update":{"conversation_id":"conv-1","step_index":2,"state":"DONE","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"cargo test"},"output":"ok"}}}),
            json!({"event":"result","result":{"conversation_id":"conv-1","status":"SUCCESS","response":"Hola","duration_seconds":1.5,"num_turns":1,"usage":{"input_tokens":10,"output_tokens":3,"thinking_tokens":2,"cache_read_tokens":4,"total_tokens":19}}}),
        ]);
        assert!(
            matches!(&events[0], AgentEvent::SessionStarted { provider_session_id, .. } if provider_session_id == "conv-1")
        );
        let deltas: String = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::TextDelta { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(deltas, "Hola");
        let starts = events
            .iter()
            .filter(
                |e| matches!(e, AgentEvent::ToolCallStarted { name, .. } if name == "run_command"),
            )
            .count();
        assert_eq!(starts, 1, "a tool step is announced once");
        assert!(events.iter().any(|e| matches!(e, AgentEvent::ToolCallCompleted { status: ToolStatus::Completed, output: Some(o), .. } if o == "ok")));
        assert!(events.iter().any(|e| matches!(e, AgentEvent::UsageReported { usage } if usage.input_tokens == 10 && usage.reasoning_output_tokens == 2 && usage.cached_input_tokens == 4)));
        assert!(matches!(
            events.last(),
            Some(AgentEvent::TurnCompleted {
                duration_ms: Some(1500),
                ..
            })
        ));
    }

    #[test]
    fn maps_error_and_cancel_results() {
        let events = parse_all(&[
            json!({"event":"result","result":{"status":"ERROR","error":"RESOURCE_EXHAUSTED: 429 quota exceeded"}}),
        ]);
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::RateLimitDetected { .. }))
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::Error { fatal: true, .. }))
        );

        let events = parse_all(&[json!({"event":"result","result":{"status":"CANCELED"}})]);
        assert!(matches!(events[0], AgentEvent::TurnCancelled { .. }));

        assert!(parse_all(&[]).is_empty());
        let mut state = AgyParseState::default();
        assert!(parse_agy_line("not json", &mut state).is_empty());
    }

    #[test]
    fn recognizes_missing_sign_in() {
        assert!(is_auth_required(
            "\u{1b}[31mError: authentication required\u{1b}[0m"
        ));
        assert!(!is_auth_required("all good"));
    }
}
