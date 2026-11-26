//! Adapter for the official Google Gemini CLI (`gemini -p --output-format stream-json`).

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
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const DEFAULT_BINARY: &str = "gemini";
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Adapter invoking the official `gemini` CLI binary in headless `stream-json` mode.
#[derive(Debug, Clone, Default)]
pub struct GeminiAdapter {
    binary_override: Option<PathBuf>,
    /// Pass `--skip-trust`: Gemini treats the task folder as trusted and loads its `.gemini/`
    /// settings. Off unless the user enables it, because a repository's settings can start MCP
    /// servers or tool commands.
    trust_workspace: bool,
}

/// Option name users see in the CLI; mentioned in error messages.
pub const TRUST_OPTION_HINT: &str = "--gemini-trust-workspace";

impl GeminiAdapter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_binary(path: PathBuf) -> Self {
        Self {
            binary_override: Some(path),
            ..Self::default()
        }
    }

    /// Let Gemini run in folders it does not trust yet (`--skip-trust`), for this adapter's runs.
    pub fn with_trusted_workspace(mut self, trust: bool) -> Self {
        self.trust_workspace = trust;
        self
    }

    pub fn trusts_workspace(&self) -> bool {
        self.trust_workspace
    }

    /// Arguments for this adapter instance, including `--skip-trust` when enabled.
    pub fn exec_args(&self, request: &TaskExecutionRequest) -> Vec<String> {
        let mut args = Self::build_exec_args(request);
        if self.trust_workspace {
            args.push("--skip-trust".to_string());
        }
        args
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
        if request.prompt.contains('\n') || request.prompt.contains('\r') {
            args.push(String::new());
        } else {
            args.push(request.prompt.clone());
        }
        args.push("--output-format".to_string());
        args.push("stream-json".to_string());

        if let Some(model) = &request.model {
            args.push("--model".to_string());
            args.push(model.clone());
        }

        match request.sandbox {
            SandboxPolicy::ReadOnly => {
                args.push("--approval-mode".to_string());
                args.push("plan".to_string());
            }
            SandboxPolicy::WorkspaceWrite => {
                args.push("--approval-mode".to_string());
                args.push("auto_edit".to_string());
            }
            SandboxPolicy::FullAccess => {
                args.push("--approval-mode".to_string());
                args.push("yolo".to_string());
            }
            SandboxPolicy::ProviderDefault => {}
        }

        args.extend(request.extra_args.iter().cloned());
        args
    }
}

impl AgentBackend for GeminiAdapter {
    fn kind(&self) -> AgentKind {
        AgentKind::Gemini
    }

    fn display_name(&self) -> &str {
        "Google Gemini CLI"
    }

    fn detect(&self) -> BoxFuture<'_, Result<CliAvailability, AgentError>> {
        Box::pin(async move {
            let Some(path) = self.resolve_exe() else {
                return Ok(CliAvailability::missing(
                    "Executable 'gemini' not found in PATH",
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
            if self.resolve_exe().is_none() {
                return Ok(AuthStatus::Unauthenticated {
                    reason: Some("gemini CLI is not installed".to_string()),
                });
            }

            // Strictly avoid reading or inspecting Gemini CLI OAuth token files directly.
            // Gemini CLI does not expose a universal non-interactive `auth status` subcommand.
            Ok(AuthStatus::Unknown {
                reason: "Gemini CLI manages OAuth interactively; run `gemini` to sign in with Google if execution reports an auth error".to_string(),
            })
        })
    }

    fn login_instruction(&self) -> LoginInstruction {
        LoginInstruction {
            command: DEFAULT_BINARY.to_string(),
            args: Vec::new(),
            description: "Run `gemini` interactively and select 'Sign in with Google' to authenticate your personal account.".to_string(),
        }
    }

    fn capabilities(&self) -> AgentCapabilities {
        // `--approval-mode` controls confirmation prompts, not OS-level sandboxing
        // (Gemini CLI OS/container sandboxing requires Docker/Podman and `--sandbox`).
        AgentCapabilities {
            streaming_deltas: true,
            session_resume: true,
            tool_use: true,
            file_editing: true,
            mcp_support: true,
            native_sandbox: false,
            auth_check_supported: false,
            known_models: vec!["gemini-2.5-pro".to_string(), "gemini-2.5-flash".to_string()],
        }
    }

    fn create_session(
        &self,
        request: CreateSessionRequest,
    ) -> BoxFuture<'_, Result<SessionHandle, AgentError>> {
        Box::pin(async move {
            Ok(SessionHandle {
                internal_id: Uuid::new_v4(),
                agent: AgentKind::Gemini,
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
                    agent: AgentKind::Gemini,
                    session_id,
                    reason: "session id cannot be empty".to_string(),
                });
            }
            Ok(SessionHandle {
                internal_id: Uuid::new_v4(),
                agent: AgentKind::Gemini,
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
                    agent: AgentKind::Gemini,
                    policy: request.sandbox,
                    reason: "Gemini CLI `--approval-mode` does not guarantee OS-level sandboxing without an explicit container sandbox".to_string(),
                });
            }

            let Some(program) = self.resolve_exe() else {
                return Err(AgentError::CliNotFound {
                    agent: AgentKind::Gemini,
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
                self.exec_args(&request),
                request.working_dir.clone(),
            );
            // Default to Google OAuth / Code Assist (personal account, no API key) when
            // running non-interactively unless the user already configured another auth env var.
            if std::env::var_os("GEMINI_API_KEY").is_none()
                && std::env::var_os("GOOGLE_GENAI_USE_VERTEXAI").is_none()
                && std::env::var_os("GOOGLE_GENAI_USE_GCA").is_none()
            {
                spec.env_set
                    .insert("GOOGLE_GENAI_USE_GCA".to_string(), "true".to_string());
            }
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
            let mut untrusted = false;
            let mut fatal_error: Option<String> = None;
            let mut last_error: Option<String> = None;

            let consume_fut = async {
                while let Some(chunk) = line_rx.recv().await {
                    match chunk {
                        StreamLine::Stdout(line) => {
                            if is_untrusted_workspace_error(&line) {
                                untrusted = true;
                            }
                            for ev in parse_gemini_jsonl_line(&line) {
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
                            if is_untrusted_workspace_error(&stderr_line) {
                                untrusted = true;
                            }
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
                agent: AgentKind::Gemini,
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
                    agent: AgentKind::Gemini,
                });
            }

            if output.timed_out {
                let _ = event_tx.try_send(AgentEvent::ExecutionStateChanged {
                    state: ExecutionState::Failed,
                });
                return Err(AgentError::Timeout {
                    agent: AgentKind::Gemini,
                    timeout_secs: request.timeout_secs.unwrap_or(0),
                });
            }

            consume_res?;

            if untrusted {
                let _ = event_tx.try_send(AgentEvent::ExecutionStateChanged {
                    state: ExecutionState::Failed,
                });
                return Err(AgentError::ExecutionFailed {
                    agent: AgentKind::Gemini,
                    exit_code: Some(output.exit_code),
                    message: untrusted_workspace_message(&request.working_dir),
                });
            }

            if let Some(msg) = rate_limit_msg {
                event_tx
                    .send(AgentEvent::ExecutionStateChanged {
                        state: ExecutionState::Failed,
                    })
                    .await?;
                return Err(AgentError::RateLimited {
                    agent: AgentKind::Gemini,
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
                    agent: AgentKind::Gemini,
                    reason: last_error
                        .or_else(|| output.stderr_lines.last().cloned())
                        .unwrap_or_else(|| {
                            "Gemini CLI reported an authentication error".to_string()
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
                    agent: AgentKind::Gemini,
                    exit_code: Some(output.exit_code),
                    message: fatal_msg,
                });
            }

            if output.exit_code != 0 {
                let msg = last_error
                    .or_else(|| {
                        meaningful_stderr(&output.stderr_lines)
                    })
                    .unwrap_or_else(|| "gemini CLI exited with non-zero status".to_string());
                event_tx
                    .send(AgentEvent::ExecutionStateChanged {
                        state: ExecutionState::Failed,
                    })
                    .await?;
                return Err(AgentError::ExecutionFailed {
                    agent: AgentKind::Gemini,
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
                agent: AgentKind::Gemini,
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

/// Gemini CLI start-up notices that are not errors and would hide the real cause.
const STDERR_NOISE: &[&str] = &[
    "warning: true color",
    "ripgrep is not available",
    "loaded cached credentials",
];

/// Stderr without colour codes and start-up notices, or `None` if nothing meaningful is left.
pub fn meaningful_stderr(lines: &[String]) -> Option<String> {
    let kept: Vec<String> = lines
        .iter()
        .map(|line| strip_ansi(line).trim().to_string())
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            !line.is_empty() && !STDERR_NOISE.iter().any(|noise| lower.starts_with(noise))
        })
        .collect();
    if kept.is_empty() {
        None
    } else {
        Some(kept.join("\n"))
    }
}

/// Whether Gemini refused to run because the folder is not trusted (headless trust check).
pub fn is_untrusted_workspace_error(text: &str) -> bool {
    let lower = strip_ansi(text).to_ascii_lowercase();
    lower.contains("not running in a trusted directory")
        || (lower.contains("trusted") && lower.contains("--skip-trust"))
}

fn untrusted_workspace_message(dir: &std::path::Path) -> String {
    format!(
        "Gemini CLI does not trust the folder {}. Trusting it lets Gemini load that \
         repository's .gemini settings (including MCP servers). If you trust it, enable \
         \"Trust this folder\" for Gemini in the desktop app or pass {TRUST_OPTION_HINT}; or open \
         `gemini` in that folder once and accept the trust prompt.",
        dir.display()
    )
}

/// Pure parser that normalizes one JSONL line emitted by `gemini -p --output-format stream-json`.
pub fn parse_gemini_jsonl_line(line: &str) -> Vec<AgentEvent> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return vec![AgentEvent::RawDiagnostic {
            source: "gemini.stdout".to_string(),
            payload: Value::String(trimmed.to_string()),
        }];
    };

    let Some(event_type) = val.get("type").and_then(Value::as_str) else {
        return vec![AgentEvent::RawDiagnostic {
            source: "gemini.unknown".to_string(),
            payload: val,
        }];
    };

    match event_type {
        "init" => {
            let sid = val
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let model = val.get("model").and_then(Value::as_str).map(str::to_string);
            vec![
                AgentEvent::SessionStarted {
                    provider_session_id: sid,
                    model,
                },
                AgentEvent::TurnStarted,
            ]
        }
        "message" => {
            let role = val
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("assistant");
            if role != "assistant" {
                return Vec::new();
            }
            let content = val
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let is_delta = val.get("delta").and_then(Value::as_bool).unwrap_or(false);
            if is_delta {
                vec![AgentEvent::TextDelta { text: content }]
            } else {
                vec![AgentEvent::MessageCompleted { text: content }]
            }
        }
        "tool_use" => {
            let call_id = val
                .get("tool_id")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_string();
            let name = val
                .get("tool_name")
                .and_then(Value::as_str)
                .unwrap_or("unknown_tool")
                .to_string();
            let arguments = val.get("parameters").cloned().unwrap_or(Value::Null);
            vec![AgentEvent::ToolCallStarted {
                call_id,
                name,
                arguments,
            }]
        }
        "tool_result" => {
            let call_id = val
                .get("tool_id")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_string();
            let name = val
                .get("tool_name")
                .and_then(Value::as_str)
                .unwrap_or(&call_id)
                .to_string();
            let status = match val.get("status").and_then(Value::as_str) {
                Some("success") => ToolStatus::Completed,
                Some("error") => ToolStatus::Failed,
                _ => ToolStatus::Completed,
            };
            let output = val
                .get("output")
                .and_then(Value::as_str)
                .map(str::to_string);
            let error = val.get("error").map(|e| match e {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            });
            vec![AgentEvent::ToolCallCompleted {
                call_id,
                name,
                status,
                output,
                error,
            }]
        }
        "error" => {
            let message = val
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("gemini stream error")
                .to_string();
            emit_error_events(message, false)
        }
        "result" => {
            let status = val
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("success");
            if status != "success" {
                let message = val
                    .pointer("/error/message")
                    .or_else(|| val.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("gemini execution failed")
                    .to_string();
                return emit_error_events(message, true);
            }

            let stats = val.get("stats");
            let usage = stats.map(parse_gemini_stats);
            let duration_ms = stats
                .and_then(|s| s.get("duration_ms"))
                .and_then(Value::as_u64);

            let mut out = Vec::new();
            if let Some(u) = &usage {
                out.push(AgentEvent::UsageReported { usage: u.clone() });
            }
            out.push(AgentEvent::TurnCompleted {
                final_text: None,
                usage,
                duration_ms,
            });
            out
        }
        _ => vec![AgentEvent::RawDiagnostic {
            source: format!("gemini.{event_type}"),
            payload: val,
        }],
    }
}

fn parse_gemini_stats(stats: &Value) -> TokenUsage {
    TokenUsage {
        input_tokens: stats
            .get("input_tokens")
            .or_else(|| stats.get("prompt_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        cached_input_tokens: stats
            .get("cached")
            .or_else(|| stats.get("cached_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        cache_write_input_tokens: 0,
        output_tokens: stats
            .get("output_tokens")
            .or_else(|| stats.get("candidates_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        reasoning_output_tokens: stats
            .get("thought_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        total_cost_usd: None,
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
    fn drops_startup_notices_from_error_output() {
        let lines = vec![
            "Warning: True color (24-bit) support not detected. Using a terminal with true color enabled will result in a better visual experience.".to_string(),
            "Ripgrep is not available. Falling back to GrepTool.".to_string(),
            "\u{1b}[31mAn unexpected critical error occurred: This client is no longer supported\u{1b}[0m".to_string(),
        ];
        assert_eq!(
            meaningful_stderr(&lines).as_deref(),
            Some("An unexpected critical error occurred: This client is no longer supported")
        );
        assert_eq!(meaningful_stderr(&lines[..2]), None);
    }

    #[test]
    fn adds_skip_trust_only_when_enabled() {
        let req = TaskExecutionRequest::new("hi", PathBuf::from("/repo"));
        assert!(!GeminiAdapter::new().exec_args(&req).contains(&"--skip-trust".to_string()));
        let trusted = GeminiAdapter::new().with_trusted_workspace(true);
        assert!(trusted.exec_args(&req).contains(&"--skip-trust".to_string()));
    }

    #[test]
    fn recognizes_untrusted_workspace_error_with_ansi_colors() {
        let raw = "\u{1b}[31mGemini CLI is not running in a trusted directory. To proceed, either use `--skip-trust`, set the `GEMINI_CLI_TRUST_WORKSPACE=true` environment variable, or trust this directory in interactive mode.\u{1b}[0m";
        assert!(is_untrusted_workspace_error(raw));
        assert!(!is_untrusted_workspace_error("rate limit exceeded"));
    }

    #[test]
    fn builds_headless_stream_json_and_resume_args() {
        let mut req = TaskExecutionRequest::new("Analyze Cargo.toml", PathBuf::from("/repo"));
        req.model = Some("gemini-2.5-pro".to_string());
        req.sandbox = SandboxPolicy::WorkspaceWrite;
        req.provider_session_id = Some("g-uuid-42".to_string());

        let args = GeminiAdapter::build_exec_args(&req);
        assert_eq!(
            args,
            vec![
                "--resume",
                "g-uuid-42",
                "-p",
                "Analyze Cargo.toml",
                "--output-format",
                "stream-json",
                "--model",
                "gemini-2.5-pro",
                "--approval-mode",
                "auto_edit",
            ]
        );
    }

    #[test]
    fn normalizes_gemini_stream_json_events() {
        let init = parse_gemini_jsonl_line(
            r#"{"type":"init","timestamp":"2026-11-25T07:00:00Z","session_id":"gem-1","model":"gemini-2.5-pro"}"#,
        );
        assert_eq!(init.len(), 2);
        assert!(matches!(
            &init[0],
            AgentEvent::SessionStarted {
                provider_session_id,
                model: Some(m)
            } if provider_session_id == "gem-1" && m == "gemini-2.5-pro"
        ));

        let delta = parse_gemini_jsonl_line(
            r#"{"type":"message","role":"assistant","content":"Chunk 1","delta":true}"#,
        );
        assert_eq!(
            delta,
            vec![AgentEvent::TextDelta {
                text: "Chunk 1".to_string(),
            }]
        );

        let tool = parse_gemini_jsonl_line(
            r#"{"type":"tool_use","tool_id":"t1","tool_name":"read_file","parameters":{"path":"Cargo.toml"}}"#,
        );
        assert!(matches!(
            &tool[0],
            AgentEvent::ToolCallStarted { call_id, name, .. } if call_id == "t1" && name == "read_file"
        ));

        let result = parse_gemini_jsonl_line(
            r#"{"type":"result","status":"success","stats":{"input_tokens":80,"output_tokens":30,"duration_ms":600}}"#,
        );
        assert_eq!(result.len(), 2);
        assert!(matches!(result[0], AgentEvent::UsageReported { .. }));
        assert!(matches!(result[1], AgentEvent::TurnCompleted { .. }));
    }
}
