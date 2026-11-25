//! Codex transport over `codex app-server`: a JSON-RPC conversation over stdio.
//!
//! Compared with `codex exec --json`, this transport lets Orchestra answer Codex's approval
//! requests (each command and each file change) through an [`ApprovalHandler`], interrupt a turn
//! cooperatively with `turn/interrupt`, and receive text token by token.
//!
//! Wire names come from `openai/codex` commit `ebd0765aafa255d63ebf690ebdffe0164dc14a0c`:
//! `codex-rs/app-server-protocol/src/rpc.rs` (no `"jsonrpc"` field), `protocol/common.rs`
//! (method tables), `protocol/v1.rs` (`initialize`) and `protocol/v2/{thread,turn,item,
//! notification,shared}.rs`. One message per line is an assumption: the stdio framing code
//! (`app-server-transport`) was not reviewed. Reasoning deltas are not consumed because their
//! method names could not be confirmed; completed `reasoning` items are used instead.

use orchestra_agent_api::{
    AgentError, ApprovalContext, ApprovalDecision, ApprovalHandler, ApprovalRequest, SandboxPolicy,
    TaskEventSender, TaskExecutionRequest, TaskExecutionResult, detect_auth_failure,
    detect_rate_limit,
};
use orchestra_events::{
    AgentEvent, AgentKind, ExecutionState, FileChange, FileChangeKind, TokenUsage, ToolStatus,
};
use orchestra_executor::{InteractiveProcess, ProcessSpec};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Time Codex gets to confirm an interruption before its process tree is terminated.
const INTERRUPT_GRACE: Duration = Duration::from_secs(5);
/// Time Codex gets to exit after stdin is closed at the end of a task.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
/// JSON-RPC "method not found", returned for server requests Orchestra does not support.
const METHOD_NOT_SUPPORTED: i64 = -32601;

/// One decoded line from the server.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Incoming {
    /// Answer to one of our requests (`result` or `error`).
    Response {
        id: Value,
        result: Result<Value, String>,
    },
    /// Request initiated by the server, typically an approval.
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

/// Classify a raw line. Non-JSON lines (for example log output) yield `None`.
pub(crate) fn classify(line: &str) -> Option<Incoming> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    let obj = value.as_object()?;
    let id = obj.get("id").cloned();
    let method = obj
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_string);
    let params = obj.get("params").cloned().unwrap_or(Value::Null);
    match (id, method) {
        (Some(id), Some(method)) => Some(Incoming::Request { id, method, params }),
        (None, Some(method)) => Some(Incoming::Notification { method, params }),
        (Some(id), None) => {
            if let Some(err) = obj.get("error") {
                let message = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error")
                    .to_string();
                Some(Incoming::Response {
                    id,
                    result: Err(message),
                })
            } else {
                Some(Incoming::Response {
                    id,
                    result: Ok(obj.get("result").cloned().unwrap_or(Value::Null)),
                })
            }
        }
        (None, None) => None,
    }
}

/// `SandboxMode` wire value for `thread/start` / `thread/resume` (kebab-case in v2).
pub(crate) fn sandbox_mode(policy: SandboxPolicy) -> Option<&'static str> {
    match policy {
        SandboxPolicy::ReadOnly => Some("read-only"),
        SandboxPolicy::WorkspaceWrite => Some("workspace-write"),
        SandboxPolicy::FullAccess => Some("danger-full-access"),
        SandboxPolicy::ProviderDefault => None,
    }
}

/// Parameters for `thread/start`, or `thread/resume` when a provider session exists.
///
/// `approvalPolicy: "untrusted"` makes Codex ask before anything outside its built-in list of
/// safe read-only commands, so those actions reach Orchestra's policy.
pub(crate) fn thread_request(request: &TaskExecutionRequest) -> (&'static str, Value) {
    let mut params = json!({
        "cwd": request.working_dir.display().to_string(),
        "approvalPolicy": "untrusted",
    });
    if let Some(mode) = sandbox_mode(request.sandbox) {
        params["sandbox"] = json!(mode);
    }
    if let Some(model) = &request.model {
        params["model"] = json!(model);
    }
    match &request.provider_session_id {
        Some(thread_id) => {
            params["threadId"] = json!(thread_id);
            params["excludeTurns"] = json!(true);
            ("thread/resume", params)
        }
        None => ("thread/start", params),
    }
}

/// Token usage of the current turn, derived from cumulative thread totals.
///
/// `thread/tokenUsage/updated` reports `total` (whole thread) and `last` (latest model call).
/// The first update of a turn fixes the baseline `total - last`, so a resumed thread does not
/// count its earlier turns.
#[derive(Debug, Default)]
pub(crate) struct TurnUsage {
    baseline: Option<TokenUsage>,
    current: Option<TokenUsage>,
}

impl TurnUsage {
    pub(crate) fn update(&mut self, params: &Value) {
        let Some(usage) = params.get("tokenUsage") else {
            return;
        };
        let total = parse_breakdown(usage.get("total"));
        if self.baseline.is_none() {
            let last = parse_breakdown(usage.get("last"));
            self.baseline = Some(subtract(&total, &last));
        }
        self.current = Some(total);
    }

    pub(crate) fn turn_usage(&self) -> Option<TokenUsage> {
        let current = self.current.as_ref()?;
        Some(match &self.baseline {
            Some(base) => subtract(current, base),
            None => current.clone(),
        })
    }
}

fn parse_breakdown(value: Option<&Value>) -> TokenUsage {
    let field = |name: &str| {
        value
            .and_then(|v| v.get(name))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    TokenUsage {
        input_tokens: field("inputTokens"),
        cached_input_tokens: field("cachedInputTokens"),
        cache_write_input_tokens: field("cacheWriteInputTokens"),
        output_tokens: field("outputTokens"),
        reasoning_output_tokens: field("reasoningOutputTokens"),
        total_cost_usd: None,
    }
}

fn subtract(a: &TokenUsage, b: &TokenUsage) -> TokenUsage {
    TokenUsage {
        input_tokens: a.input_tokens.saturating_sub(b.input_tokens),
        cached_input_tokens: a.cached_input_tokens.saturating_sub(b.cached_input_tokens),
        cache_write_input_tokens: a
            .cache_write_input_tokens
            .saturating_sub(b.cache_write_input_tokens),
        output_tokens: a.output_tokens.saturating_sub(b.output_tokens),
        reasoning_output_tokens: a
            .reasoning_output_tokens
            .saturating_sub(b.reasoning_output_tokens),
        total_cost_usd: None,
    }
}

/// Map a `TurnError` (`turn.error` of a failed turn) to an adapter error.
pub(crate) fn classify_turn_error(error: Option<&Value>) -> AgentError {
    let message = error
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("Codex reported a failed turn")
        .to_string();
    let info = error.and_then(|e| e.get("codexErrorInfo"));
    let info_name = info.and_then(|i| match i {
        Value::String(s) => Some(s.as_str()),
        Value::Object(map) => map.keys().next().map(String::as_str),
        _ => None,
    });
    let http_status = info
        .and_then(Value::as_object)
        .and_then(|map| map.values().next())
        .and_then(|inner| inner.get("httpStatusCode"))
        .and_then(Value::as_u64);

    let rate_limited = matches!(info_name, Some("usageLimitExceeded" | "rateLimitExceeded"))
        || http_status == Some(429);
    let unauthorized = info_name == Some("unauthorized") || http_status == Some(401);

    if rate_limited || (info_name.is_none() && detect_rate_limit(&message).is_some()) {
        AgentError::RateLimited {
            agent: AgentKind::Codex,
            message,
            retry_after_secs: None,
        }
    } else if unauthorized || (info_name.is_none() && detect_auth_failure(&message)) {
        AgentError::NotAuthenticated {
            agent: AgentKind::Codex,
            reason: message,
        }
    } else {
        AgentError::ExecutionFailed {
            agent: AgentKind::Codex,
            exit_code: None,
            message,
        }
    }
}

fn item_status(item: &Value) -> ToolStatus {
    match item.get("status").and_then(Value::as_str) {
        Some("completed") => ToolStatus::Completed,
        Some("failed") => ToolStatus::Failed,
        Some("declined") => ToolStatus::Declined,
        _ => ToolStatus::InProgress,
    }
}

fn file_changes(item: &Value) -> Vec<FileChange> {
    item.get("changes")
        .and_then(Value::as_array)
        .map(|changes| {
            changes
                .iter()
                .filter_map(|change| {
                    let path = change.get("path")?.as_str()?.to_string();
                    let kind = match change
                        .get("kind")
                        .and_then(|k| k.get("type"))
                        .and_then(Value::as_str)
                    {
                        Some("add") => FileChangeKind::Add,
                        Some("delete") => FileChangeKind::Delete,
                        _ => FileChangeKind::Update,
                    };
                    Some(FileChange { path, kind })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn tool_name(item: &Value) -> Option<String> {
    match item.get("type").and_then(Value::as_str)? {
        "commandExecution" => Some("command_execution".to_string()),
        "fileChange" => Some("file_change".to_string()),
        "webSearch" => Some("web_search".to_string()),
        "mcpToolCall" => {
            let server = item.get("server").and_then(Value::as_str).unwrap_or("?");
            let tool = item.get("tool").and_then(Value::as_str).unwrap_or("?");
            Some(format!("mcp:{server}/{tool}"))
        }
        _ => None,
    }
}

/// Normalized events for `item/started` and `item/completed`.
pub(crate) fn item_events(item: &Value, completed: bool) -> Vec<AgentEvent> {
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();

    if completed {
        match kind {
            "agentMessage" => {
                let text = item.get("text").and_then(Value::as_str).unwrap_or_default();
                return vec![AgentEvent::MessageCompleted {
                    text: text.to_string(),
                }];
            }
            "reasoning" => {
                let summary: Vec<&str> = item
                    .get("summary")
                    .and_then(Value::as_array)
                    .map(|parts| parts.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                if summary.is_empty() {
                    return Vec::new();
                }
                return vec![AgentEvent::ReasoningDelta {
                    text: summary.join("\n"),
                }];
            }
            "fileChange" => {
                let status = item_status(item);
                let mut events = vec![AgentEvent::ToolCallCompleted {
                    call_id: id,
                    name: "file_change".to_string(),
                    status,
                    output: None,
                    error: None,
                }];
                let changes = file_changes(item);
                if !changes.is_empty() {
                    events.push(AgentEvent::FileChanged { changes, status });
                }
                return events;
            }
            _ => {}
        }
        let Some(name) = tool_name(item) else {
            return Vec::new();
        };
        let output = item
            .get("aggregatedOutput")
            .and_then(Value::as_str)
            .map(str::to_string);
        let error = item.get("error").filter(|e| !e.is_null()).map(|e| {
            e.as_str()
                .map(str::to_string)
                .unwrap_or_else(|| e.to_string())
        });
        vec![AgentEvent::ToolCallCompleted {
            call_id: id,
            name,
            status: item_status(item),
            output,
            error,
        }]
    } else {
        let Some(name) = tool_name(item) else {
            return Vec::new();
        };
        let arguments = match kind {
            "commandExecution" => json!({
                "command": item.get("command").cloned().unwrap_or(Value::Null),
                "cwd": item.get("cwd").cloned().unwrap_or(Value::Null),
            }),
            "mcpToolCall" => item.get("arguments").cloned().unwrap_or(Value::Null),
            "fileChange" => json!({
                "paths": file_changes(item).into_iter().map(|c| c.path).collect::<Vec<_>>(),
            }),
            _ => Value::Null,
        };
        vec![AgentEvent::ToolCallStarted {
            call_id: id,
            name,
            arguments,
        }]
    }
}

/// Why the turn is being stopped from Orchestra's side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopReason {
    Cancelled,
    Timeout,
}

struct Connection {
    process: InteractiveProcess,
    next_id: i64,
}

impl Connection {
    async fn send(&mut self, message: &Value) -> Result<(), AgentError> {
        self.process
            .write_line(&message.to_string())
            .await
            .map_err(|err| protocol_error(format!("could not write to codex app-server: {err}")))
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<i64, AgentError> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({ "id": id, "method": method, "params": params }))
            .await?;
        Ok(id)
    }

    async fn notify(&mut self, method: &str) -> Result<(), AgentError> {
        self.send(&json!({ "method": method })).await
    }

    async fn reply(&mut self, id: Value, result: Value) -> Result<(), AgentError> {
        self.send(&json!({ "id": id, "result": result })).await
    }

    async fn reply_error(&mut self, id: Value, message: &str) -> Result<(), AgentError> {
        self.send(&json!({
            "id": id,
            "error": { "code": METHOD_NOT_SUPPORTED, "message": message },
        }))
        .await
    }

    fn eof_error(&self) -> AgentError {
        let tail = self.process.stderr_tail().join("\n");
        let message = if tail.is_empty() {
            "codex app-server closed its output unexpectedly".to_string()
        } else {
            format!("codex app-server closed its output unexpectedly: {tail}")
        };
        if detect_auth_failure(&tail) {
            AgentError::NotAuthenticated {
                agent: AgentKind::Codex,
                reason: message,
            }
        } else {
            AgentError::ExecutionFailed {
                agent: AgentKind::Codex,
                exit_code: None,
                message,
            }
        }
    }

    /// Wait for the response to request `id` during setup, before any turn is running.
    /// Notifications are ignored and unexpected server requests are refused.
    async fn await_response(
        &mut self,
        id: i64,
        cancel: &CancellationToken,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<Result<Value, String>, StopOrError> {
        loop {
            let line = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(StopOrError::Stop(StopReason::Cancelled)),
                _ = sleep_until_opt(deadline) => return Err(StopOrError::Stop(StopReason::Timeout)),
                line = self.process.next_line() => line,
            };
            let line = line
                .map_err(|err| StopOrError::Error(protocol_error(err.to_string())))?
                .ok_or_else(|| StopOrError::Error(self.eof_error()))?;
            match classify(&line) {
                Some(Incoming::Response { id: rid, result }) if rid == json!(id) => {
                    return Ok(result);
                }
                Some(Incoming::Request {
                    id: rid, method, ..
                }) => {
                    let message = format!("unexpected request '{method}' before the turn started");
                    self.reply_error(rid, &message)
                        .await
                        .map_err(StopOrError::Error)?;
                }
                _ => {}
            }
        }
    }
}

enum StopOrError {
    Stop(StopReason),
    Error(AgentError),
}

fn protocol_error(message: String) -> AgentError {
    AgentError::ProtocolError {
        agent: AgentKind::Codex,
        message,
    }
}

fn response_error(method: &str, message: String) -> AgentError {
    if detect_auth_failure(&message) {
        AgentError::NotAuthenticated {
            agent: AgentKind::Codex,
            reason: message,
        }
    } else {
        AgentError::ExecutionFailed {
            agent: AgentKind::Codex,
            exit_code: None,
            message: format!("codex app-server rejected {method}: {message}"),
        }
    }
}

fn stop_error(reason: StopReason, timeout_secs: Option<u64>) -> AgentError {
    match reason {
        StopReason::Cancelled => AgentError::Cancelled {
            agent: AgentKind::Codex,
        },
        StopReason::Timeout => AgentError::Timeout {
            agent: AgentKind::Codex,
            timeout_secs: timeout_secs.unwrap_or(0),
        },
    }
}

async fn sleep_until_opt(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(dl) => tokio::time::sleep_until(dl).await,
        None => std::future::pending::<()>().await,
    }
}

/// Run one task through `codex app-server`.
pub(crate) async fn execute(
    program: PathBuf,
    approvals: Arc<dyn ApprovalHandler>,
    request: TaskExecutionRequest,
    event_tx: mpsc::Sender<AgentEvent>,
    cancel: CancellationToken,
) -> Result<TaskExecutionResult, AgentError> {
    let started = Instant::now();
    let event_tx = TaskEventSender::new(
        event_tx,
        AgentKind::Codex,
        cancel.clone(),
        request.timeout_secs,
    );
    let deadline = event_tx
        .remaining_timeout()
        .map(|d| tokio::time::Instant::now() + d);

    event_tx
        .send(AgentEvent::ExecutionStateChanged {
            state: ExecutionState::Running,
        })
        .await?;

    let spec = ProcessSpec::new(
        program,
        vec!["app-server".to_string()],
        request.working_dir.clone(),
    );
    let process = InteractiveProcess::spawn(&spec).map_err(|err| AgentError::ExecutionFailed {
        agent: AgentKind::Codex,
        exit_code: None,
        message: err.to_string(),
    })?;
    let mut conn = Connection {
        process,
        next_id: 0,
    };

    let outcome = run_conversation(
        &mut conn, &approvals, &request, &event_tx, &cancel, deadline,
    )
    .await;

    match outcome {
        Ok(mut result) => {
            let exit = conn.process.shutdown(SHUTDOWN_GRACE).await;
            result.exit_code = exit.unwrap_or(0);
            result.duration_ms = started.elapsed().as_millis() as u64;
            event_tx
                .send(AgentEvent::ExecutionStateChanged {
                    state: ExecutionState::Completed,
                })
                .await?;
            Ok(result)
        }
        Err(err) => {
            conn.process.terminate().await;
            let state = if matches!(err, AgentError::Cancelled { .. }) {
                let _ = event_tx.try_send(AgentEvent::TurnCancelled {
                    reason: Some("cancelled by caller".to_string()),
                });
                ExecutionState::Cancelled
            } else {
                ExecutionState::Failed
            };
            let _ = event_tx.try_send(AgentEvent::ExecutionStateChanged { state });
            Err(err)
        }
    }
}

async fn run_conversation(
    conn: &mut Connection,
    approvals: &Arc<dyn ApprovalHandler>,
    request: &TaskExecutionRequest,
    event_tx: &TaskEventSender,
    cancel: &CancellationToken,
    deadline: Option<tokio::time::Instant>,
) -> Result<TaskExecutionResult, AgentError> {
    let setup_stop = |stop: StopOrError| match stop {
        StopOrError::Stop(reason) => stop_error(reason, request.timeout_secs),
        StopOrError::Error(err) => err,
    };

    // Handshake.
    let init_id = conn
        .request(
            "initialize",
            json!({
                "clientInfo": {
                    "name": "orchestra",
                    "title": "Orchestra",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            }),
        )
        .await?;
    conn.await_response(init_id, cancel, deadline)
        .await
        .map_err(setup_stop)?
        .map_err(|msg| response_error("initialize", msg))?;
    conn.notify("initialized").await?;

    // Thread.
    let (thread_method, thread_params) = thread_request(request);
    let thread_req = conn.request(thread_method, thread_params).await?;
    let thread_result = conn
        .await_response(thread_req, cancel, deadline)
        .await
        .map_err(setup_stop)?
        .map_err(|msg| response_error(thread_method, msg))?;
    let thread_id = thread_result
        .pointer("/thread/id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| protocol_error(format!("{thread_method} response has no thread.id")))?;
    let model = thread_result
        .get("model")
        .and_then(Value::as_str)
        .map(str::to_string);
    event_tx
        .send(AgentEvent::SessionStarted {
            provider_session_id: thread_id.clone(),
            model,
        })
        .await?;

    // Turn.
    let turn_req = conn
        .request(
            "turn/start",
            json!({
                "threadId": thread_id,
                "input": [{ "type": "text", "text": request.prompt }],
            }),
        )
        .await?;

    let ctx = ApprovalContext {
        agent: AgentKind::Codex,
        task_id: request.task_id,
        workspace_root: request.working_dir.clone(),
    };
    let mut turn_id: Option<String> = None;
    let mut final_text = String::new();
    let mut usage = TurnUsage::default();
    let mut last_error: Option<String> = None;
    let mut file_paths: HashMap<String, Vec<PathBuf>> = HashMap::new();
    let mut stop: Option<StopReason> = None;
    let mut grace_deadline: Option<tokio::time::Instant> = None;

    loop {
        let line = tokio::select! {
            biased;
            _ = cancel.cancelled(), if stop.is_none() => {
                stop = Some(StopReason::Cancelled);
                None
            }
            _ = sleep_until_opt(deadline), if stop.is_none() => {
                stop = Some(StopReason::Timeout);
                None
            }
            _ = sleep_until_opt(grace_deadline), if grace_deadline.is_some() => {
                // Codex did not confirm the interruption in time; the caller kills the tree.
                return Err(stop_error(stop.unwrap_or(StopReason::Cancelled), request.timeout_secs));
            }
            line = conn.process.next_line() => Some(line),
        };

        let Some(line) = line else {
            // Just stopped: ask Codex to interrupt the turn and keep reading until it confirms.
            match &turn_id {
                Some(tid) if grace_deadline.is_none() => {
                    conn.request(
                        "turn/interrupt",
                        json!({ "threadId": thread_id, "turnId": tid }),
                    )
                    .await?;
                    grace_deadline = Some(tokio::time::Instant::now() + INTERRUPT_GRACE);
                }
                Some(_) => {}
                None => {
                    return Err(stop_error(
                        stop.unwrap_or(StopReason::Cancelled),
                        request.timeout_secs,
                    ));
                }
            }
            continue;
        };

        let line = line.map_err(|err| protocol_error(err.to_string()))?;
        let Some(line) = line else {
            return Err(conn.eof_error());
        };
        let Some(message) = classify(&line) else {
            tracing::debug!("ignoring non-JSON line from codex app-server: {line}");
            continue;
        };

        // Events go out with backpressure while the turn runs; once stopping, best effort only.
        let mut emit = Vec::new();

        match message {
            Incoming::Response { id, result } => {
                if id == json!(turn_req) {
                    let value = result.map_err(|msg| response_error("turn/start", msg))?;
                    if turn_id.is_none() {
                        turn_id = value
                            .pointer("/turn/id")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                    }
                }
                // Other responses (e.g. to turn/interrupt) carry nothing we need.
            }
            Incoming::Request { id, method, params } => match method.as_str() {
                "item/commandExecution/requestApproval" => {
                    let approval = ApprovalRequest::Command {
                        command: params
                            .get("command")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        cwd: params.get("cwd").and_then(Value::as_str).map(PathBuf::from),
                        reason: params
                            .get("reason")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                    };
                    let decision = approvals.decide(&ctx, &approval).await;
                    emit.push(permission_event(&approval, &decision));
                    conn.reply(id, json!({ "decision": wire_decision(&decision) }))
                        .await?;
                }
                "item/fileChange/requestApproval" => {
                    let item_id = params.get("itemId").and_then(Value::as_str);
                    let paths = item_id
                        .and_then(|item| file_paths.get(item))
                        .cloned()
                        .unwrap_or_default();
                    let approval = ApprovalRequest::FileChange {
                        paths,
                        reason: params
                            .get("reason")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                    };
                    // Fail closed: a change whose files are unknown cannot be checked.
                    let decision = match &approval {
                        ApprovalRequest::FileChange { paths, .. } if paths.is_empty() => {
                            ApprovalDecision::Deny {
                                reason: "the files affected by this change are unknown".to_string(),
                            }
                        }
                        _ => approvals.decide(&ctx, &approval).await,
                    };
                    emit.push(permission_event(&approval, &decision));
                    conn.reply(id, json!({ "decision": wire_decision(&decision) }))
                        .await?;
                }
                other => {
                    let msg = format!("Orchestra does not support the '{other}' request");
                    emit.push(AgentEvent::PermissionRequested {
                        action: other.to_string(),
                        reason: Some(msg.clone()),
                    });
                    conn.reply_error(id, &msg).await?;
                }
            },
            Incoming::Notification { method, params } => match method.as_str() {
                "turn/started" => {
                    if turn_id.is_none() {
                        turn_id = params
                            .pointer("/turn/id")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                    }
                    emit.push(AgentEvent::TurnStarted);
                }
                "item/agentMessage/delta" => {
                    if let Some(delta) = params.get("delta").and_then(Value::as_str) {
                        emit.push(AgentEvent::TextDelta {
                            text: delta.to_string(),
                        });
                    }
                }
                "item/started" | "item/completed" => {
                    let completed = method == "item/completed";
                    if let Some(item) = params.get("item") {
                        if !completed
                            && item.get("type").and_then(Value::as_str) == Some("fileChange")
                            && let Some(item_id) = item.get("id").and_then(Value::as_str)
                        {
                            let paths = file_changes(item)
                                .into_iter()
                                .map(|c| PathBuf::from(c.path))
                                .collect();
                            file_paths.insert(item_id.to_string(), paths);
                        }
                        for ev in item_events(item, completed) {
                            if let AgentEvent::MessageCompleted { text } = &ev {
                                final_text = text.clone();
                            }
                            emit.push(ev);
                        }
                    }
                }
                "thread/tokenUsage/updated" => usage.update(&params),
                "error" => {
                    if let Some(msg) = params.pointer("/error/message").and_then(Value::as_str) {
                        let will_retry = params
                            .get("willRetry")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        if let Some(rate) = detect_rate_limit(msg) {
                            emit.push(AgentEvent::RateLimitDetected {
                                message: rate,
                                retry_after_secs: None,
                            });
                        }
                        emit.push(AgentEvent::Error {
                            message: msg.to_string(),
                            fatal: !will_retry,
                        });
                        last_error = Some(msg.to_string());
                    }
                }
                "turn/completed" => {
                    let turn = params.get("turn").cloned().unwrap_or(Value::Null);
                    let completed_id = turn.get("id").and_then(Value::as_str);
                    if let (Some(ours), Some(theirs)) = (&turn_id, completed_id)
                        && ours != theirs
                    {
                        continue;
                    }
                    let turn_usage = usage.turn_usage();
                    match turn.get("status").and_then(Value::as_str) {
                        Some("completed") => {
                            if let Some(u) = &turn_usage {
                                event_tx
                                    .send(AgentEvent::UsageReported { usage: u.clone() })
                                    .await?;
                            }
                            event_tx
                                .send(AgentEvent::TurnCompleted {
                                    final_text: Some(final_text.clone()),
                                    usage: turn_usage.clone(),
                                    duration_ms: turn.get("durationMs").and_then(Value::as_u64),
                                })
                                .await?;
                            return Ok(TaskExecutionResult {
                                task_id: request.task_id,
                                agent: AgentKind::Codex,
                                provider_session_id: Some(thread_id),
                                final_text,
                                usage: turn_usage,
                                duration_ms: 0,
                                exit_code: 0,
                                rate_limited: false,
                                cancelled: false,
                            });
                        }
                        Some("interrupted") => {
                            return Err(stop_error(
                                stop.unwrap_or(StopReason::Cancelled),
                                request.timeout_secs,
                            ));
                        }
                        _ => {
                            let mut err = classify_turn_error(turn.get("error"));
                            if let (AgentError::ExecutionFailed { message, .. }, Some(last)) =
                                (&mut err, &last_error)
                                && message == "Codex reported a failed turn"
                            {
                                message.clone_from(last);
                            }
                            if let AgentError::RateLimited { message, .. } = &err {
                                let _ = event_tx.try_send(AgentEvent::RateLimitDetected {
                                    message: message.clone(),
                                    retry_after_secs: None,
                                });
                            }
                            return Err(err);
                        }
                    }
                }
                _ => {}
            },
        }

        for ev in emit {
            if stop.is_some() {
                let _ = event_tx.try_send(ev);
            } else if let Err(err) = event_tx.send(ev).await {
                // The task budget ran out or the caller cancelled while delivering: stop the turn.
                stop = Some(match err {
                    AgentError::Timeout { .. } => StopReason::Timeout,
                    _ => StopReason::Cancelled,
                });
            }
        }
    }
}

fn wire_decision(decision: &ApprovalDecision) -> &'static str {
    match decision {
        ApprovalDecision::Approve => "accept",
        // "decline" lets the agent continue the turn without that action; "cancel" would abort.
        ApprovalDecision::Deny { .. } => "decline",
    }
}

fn permission_event(request: &ApprovalRequest, decision: &ApprovalDecision) -> AgentEvent {
    let reason = match decision {
        ApprovalDecision::Approve => "approved by Orchestra policy".to_string(),
        ApprovalDecision::Deny { reason } => format!("denied by Orchestra policy: {reason}"),
    };
    AgentEvent::PermissionRequested {
        action: request.summary(),
        reason: Some(reason),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_requests_responses_and_notifications_without_jsonrpc_field() {
        assert_eq!(
            classify(r#"{"id":1,"result":{"userAgent":"codex"}}"#),
            Some(Incoming::Response {
                id: json!(1),
                result: Ok(json!({"userAgent":"codex"})),
            })
        );
        assert_eq!(
            classify(r#"{"id":2,"error":{"code":-32600,"message":"bad"}}"#),
            Some(Incoming::Response {
                id: json!(2),
                result: Err("bad".to_string()),
            })
        );
        assert!(matches!(
            classify(r#"{"id":"srv-1","method":"item/commandExecution/requestApproval","params":{}}"#),
            Some(Incoming::Request { method, .. }) if method == "item/commandExecution/requestApproval"
        ));
        assert!(matches!(
            classify(r#"{"method":"turn/started","params":{"turn":{"id":"t"}}}"#),
            Some(Incoming::Notification { method, .. }) if method == "turn/started"
        ));
        assert_eq!(classify("not json: codex starting"), None);
    }

    #[test]
    fn builds_thread_start_and_resume_params() {
        let mut req = TaskExecutionRequest::new("hi", PathBuf::from("/repo"));
        req.sandbox = SandboxPolicy::ReadOnly;
        req.model = Some("gpt-5.3-codex".to_string());
        let (method, params) = thread_request(&req);
        assert_eq!(method, "thread/start");
        assert_eq!(params["approvalPolicy"], "untrusted");
        assert_eq!(params["sandbox"], "read-only");
        assert_eq!(params["model"], "gpt-5.3-codex");

        req.provider_session_id = Some("thr-9".to_string());
        req.sandbox = SandboxPolicy::ProviderDefault;
        let (method, params) = thread_request(&req);
        assert_eq!(method, "thread/resume");
        assert_eq!(params["threadId"], "thr-9");
        assert_eq!(params["excludeTurns"], true);
        assert!(params.get("sandbox").is_none());
    }

    #[test]
    fn turn_usage_excludes_previous_turns_of_a_resumed_thread() {
        let mut usage = TurnUsage::default();
        usage.update(&json!({"tokenUsage": {
            "total": {"inputTokens": 1100, "outputTokens": 150, "cachedInputTokens": 0},
            "last": {"inputTokens": 100, "outputTokens": 50, "cachedInputTokens": 0},
        }}));
        usage.update(&json!({"tokenUsage": {
            "total": {"inputTokens": 1300, "outputTokens": 200},
            "last": {"inputTokens": 200, "outputTokens": 50},
        }}));
        let turn = usage.turn_usage().unwrap();
        assert_eq!(turn.input_tokens, 300);
        assert_eq!(turn.output_tokens, 100);
    }

    #[test]
    fn maps_items_to_normalized_events() {
        let started = item_events(
            &json!({"type":"commandExecution","id":"c1","command":"cargo test","cwd":"/repo","status":"inProgress"}),
            false,
        );
        assert!(
            matches!(&started[0], AgentEvent::ToolCallStarted { name, .. } if name == "command_execution")
        );

        let done = item_events(
            &json!({"type":"commandExecution","id":"c1","status":"declined","aggregatedOutput":null}),
            true,
        );
        assert!(matches!(
            &done[0],
            AgentEvent::ToolCallCompleted {
                status: ToolStatus::Declined,
                ..
            }
        ));

        let edits = item_events(
            &json!({"type":"fileChange","id":"f1","status":"completed","changes":[
                {"path":"src/a.rs","kind":{"type":"add"},"diff":""},
                {"path":"src/b.rs","kind":{"type":"update","move_path":null},"diff":""}
            ]}),
            true,
        );
        assert!(matches!(
            &edits[1],
            AgentEvent::FileChanged { changes, .. }
                if changes.len() == 2 && changes[0].kind == FileChangeKind::Add
        ));

        let message = item_events(
            &json!({"type":"agentMessage","id":"m1","text":"Done"}),
            true,
        );
        assert_eq!(
            message,
            vec![AgentEvent::MessageCompleted {
                text: "Done".to_string()
            }]
        );
    }

    #[test]
    fn classifies_turn_errors_by_codex_error_info() {
        assert!(matches!(
            classify_turn_error(Some(
                &json!({"message":"slow down","codexErrorInfo":"usageLimitExceeded"})
            )),
            AgentError::RateLimited { .. }
        ));
        assert!(matches!(
            classify_turn_error(Some(
                &json!({"message":"x","codexErrorInfo":{"httpConnectionFailed":{"httpStatusCode":401}}})
            )),
            AgentError::NotAuthenticated { .. }
        ));
        assert!(matches!(
            classify_turn_error(Some(&json!({"message":"boom","codexErrorInfo":"other"}))),
            AgentError::ExecutionFailed { .. }
        ));
    }
}
