//! A local, single-project UI connection to the existing Orchestra runtime.

use orchestra_agent_api::{AuthStatus, SandboxPolicy};
use orchestra_events::{AgentEvent, EventEnvelope};
use orchestra_protocol::{
    AgentSummary, CancelTaskParams, InitializeParams, InitializeResult, MAX_FRAME_BYTES,
    MAX_PROMPT_BYTES, PROTOCOL_VERSION, Request, StartTaskParams, TaskCancelled, TaskEvent,
    TaskStarted,
};
use orchestra_runtime::{OrchestraRuntime, RunTaskOutcome, RunTaskRequest, RuntimeError};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{io, path::PathBuf, sync::Arc, time::Duration};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct RunningTask {
    id: Uuid,
    cancel: CancellationToken,
    handle: JoinHandle<Result<RunTaskOutcome, RuntimeError>>,
}

impl Drop for RunningTask {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.handle.abort();
    }
}

struct RpcError(i32, String);

fn params<T: DeserializeOwned>(value: Value) -> Result<T, RpcError> {
    serde_json::from_value(value).map_err(|err| RpcError(-32602, err.to_string()))
}

fn error_response(id: Value, code: i32, message: impl ToString) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "error":{"code":code,"message":message.to_string()}})
}

async fn write_json(output: &mut (impl AsyncWrite + Unpin), value: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    if bytes.len() >= MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "output frame too large",
        ));
    }
    bytes.push(b'\n');
    tokio::time::timeout(Duration::from_secs(10), async {
        output.write_all(&bytes).await?;
        output.flush().await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "client stopped reading"))?
}

async fn notify(output: &mut (impl AsyncWrite + Unpin), event: TaskEvent) -> io::Result<()> {
    write_json(
        output,
        &json!({"jsonrpc":"2.0", "method":"task/event", "params":event}),
    )
    .await
}

fn progress(envelope: EventEnvelope, run_id: Uuid) -> Option<TaskEvent> {
    if envelope.task_id != run_id {
        return None;
    }
    let run_id = run_id.to_string();
    match envelope.event {
        AgentEvent::TextDelta { text } => Some(TaskEvent::Text {
            run_id,
            text,
            delta: true,
        }),
        AgentEvent::MessageCompleted { text } => Some(TaskEvent::Text {
            run_id,
            text,
            delta: false,
        }),
        AgentEvent::ToolCallStarted { name, .. } => Some(TaskEvent::Status {
            run_id,
            message: format!("Herramienta: {name}"),
        }),
        AgentEvent::Error { message, .. } | AgentEvent::RateLimitDetected { message, .. } => {
            Some(TaskEvent::Status { run_id, message })
        }
        _ => None,
    }
}

async fn dispatch(
    request: Request,
    initialized: &mut bool,
    runtime: &Arc<OrchestraRuntime>,
    workspace: &std::path::Path,
    running: &mut Option<RunningTask>,
) -> Result<Value, RpcError> {
    if request.method == "initialize" {
        let init: InitializeParams = params(request.params)?;
        if init.protocol_version != PROTOCOL_VERSION {
            return Err(RpcError(-32602, "unsupported protocol version".into()));
        }
        *initialized = true;
        return Ok(json!(InitializeResult {
            protocol_version: PROTOCOL_VERSION,
            server_version: env!("CARGO_PKG_VERSION").into(),
            workspace: workspace.display().to_string(),
        }));
    }
    if !*initialized {
        return Err(RpcError(-32000, "initialize the connection first".into()));
    }
    match request.method.as_str() {
        "agents/list" => {
            if running.is_some() {
                return Err(RpcError(-32001, "a task is already running".into()));
            }
            let agents: Vec<_> = runtime
                .detect_all()
                .await
                .into_iter()
                .map(|diag| {
                    let authenticated = matches!(diag.auth, AuthStatus::Authenticated { .. });
                    let auth_status = match diag.auth {
                        AuthStatus::Authenticated { .. } => "authenticated",
                        AuthStatus::Unauthenticated { .. } => "unauthenticated",
                        AuthStatus::Unknown { .. } => "unknown",
                    };
                    AgentSummary {
                        agent: diag.agent.to_string(),
                        display_name: diag.display_name,
                        installed: diag.availability.installed,
                        authenticated,
                        auth_status: auth_status.into(),
                        version: diag.availability.version,
                    }
                })
                .collect();
            Ok(json!(agents))
        }
        "tasks/start" => {
            let start: StartTaskParams = params(request.params)?;
            if start.prompt.trim().is_empty() || start.prompt.len() > MAX_PROMPT_BYTES {
                return Err(RpcError(
                    -32602,
                    "prompt must contain 1 to 65536 UTF-8 bytes".into(),
                ));
            }
            if running.is_some() {
                return Err(RpcError(-32001, "a task is already running".into()));
            }
            let mut req = RunTaskRequest::new(start.prompt, workspace.to_path_buf());
            if let Some(agent) = start.agent {
                req.forced_agent = Some(
                    runtime
                        .registered_agents()
                        .into_iter()
                        .find(|kind| kind.as_str() == agent)
                        .ok_or_else(|| RpcError(-32602, "unknown agent".into()))?,
                );
            }
            let id = Uuid::new_v4();
            req.task_id = Some(id);
            // shortcut: the first UI protocol is read-only, add reviewed write permissions later.
            req.sandbox = SandboxPolicy::ReadOnly;
            req.timeout_secs = Some(300);
            let cancel = CancellationToken::new();
            let task_runtime = Arc::clone(runtime);
            let task_cancel = cancel.clone();
            let handle = tokio::spawn(async move { task_runtime.execute(req, task_cancel).await });
            *running = Some(RunningTask { id, cancel, handle });
            Ok(json!(TaskStarted {
                run_id: id.to_string()
            }))
        }
        "tasks/cancel" => {
            let cancel: CancelTaskParams = params(request.params)?;
            let id = Uuid::parse_str(&cancel.run_id)
                .map_err(|_| RpcError(-32602, "invalid run_id".into()))?;
            let matched = running.as_ref().filter(|run| run.id == id);
            if let Some(run) = matched {
                run.cancel.cancel();
            }
            Ok(json!(TaskCancelled {
                cancelled: matched.is_some()
            }))
        }
        _ => Err(RpcError(-32601, "method not found".into())),
    }
}

/// Serve one connection, bound to one directory. EOF cancels the active task and waits for cleanup.
/// Frames are single JSON-RPC messages, delimited by LF, capped at 1 MiB (no batch requests).
pub async fn serve(
    runtime: Arc<OrchestraRuntime>,
    workspace: PathBuf,
    mut input: impl AsyncBufRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let workspace = workspace.canonicalize()?;
    if !workspace.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "workspace must be a directory",
        ));
    }
    let mut events = runtime.subscribe_events();
    let mut initialized = false;
    let mut running: Option<RunningTask> = None;
    let mut frame = Vec::new();
    let result = async {
        loop {
            let remaining = MAX_FRAME_BYTES + 1 - frame.len();
            let mut limited_input = (&mut input).take(remaining as u64);
            tokio::select! {
                read = limited_input.read_until(b'\n', &mut frame) => {
                    let size = read?;
                    if size == 0 && frame.is_empty() { break; }
                    if frame.len() > MAX_FRAME_BYTES {
                        write_json(&mut output, &error_response(Value::Null, -32600, "frame too large")).await?;
                        break;
                    }
                    let raw: Value = match serde_json::from_slice(&frame) {
                        Ok(raw) => raw,
                        Err(err) => {
                            write_json(&mut output, &error_response(Value::Null, -32700, err)).await?;
                            frame.clear();
                            continue;
                        }
                    };
                    frame.clear();
                    let request = match serde_json::from_value::<Request>(raw) {
                        Ok(req) if req.jsonrpc == "2.0" => req,
                        _ => {
                            write_json(&mut output, &error_response(Value::Null, -32600, "invalid request")).await?;
                            continue;
                        }
                    };
                    let Some(id) = request.id.clone() else { continue; };
                    let id = json!(id);
                    let reply = match dispatch(request, &mut initialized, &runtime, &workspace, &mut running).await {
                        Ok(value) => json!({"jsonrpc":"2.0", "id":id,"result":value}),
                        Err(RpcError(code, message)) => error_response(id, code, message),
                    };
                    write_json(&mut output, &reply).await?;
                }
                event = events.recv(), if running.is_some() => {
                    match event {
                        Ok(env) => {
                            if let Some(event) = progress(env, running.as_ref().unwrap().id) {
                                notify(&mut output, event).await?;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            notify(&mut output, TaskEvent::Status {
                                run_id: running.as_ref().unwrap().id.to_string(),
                                message: "Se omitieron eventos; el resultado final se conserva.".into(),
                            }).await?;
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                finished = async {
                    match running.as_mut() {
                        Some(run) => (&mut run.handle).await,
                        None => std::future::pending().await,
                    }
                } => {
                    let run = running.take().unwrap();
                    loop {
                        match events.try_recv() {
                            Ok(env) => if let Some(event) = progress(env, run.id) { notify(&mut output, event).await?; },
                            Err(broadcast::error::TryRecvError::Lagged(_)) => {
                                notify(&mut output, TaskEvent::Status {
                                    run_id: run.id.to_string(),
                                    message: "Se omitieron eventos; el resultado final se conserva.".into(),
                                }).await?;
                            }
                            Err(_) => break,
                        }
                    }
                    let (session_id, text, error) = match finished {
                        Ok(Ok(out)) => (Some(out.session_id.to_string()), Some(out.result.final_text), None),
                        Ok(Err(err)) => (None, None, Some(err.to_string())),
                        Err(err) => (None, None, Some(format!("task failed: {err}"))),
                    };
                    notify(&mut output, TaskEvent::Finished { run_id: run.id.to_string(), session_id, text, error }).await?;
                }
            }
        }
        Ok(())
    }.await;
    if let Some(mut run) = running.take() {
        run.cancel.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(10), &mut run.handle).await;
    }
    result
}
