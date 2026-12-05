//! A local, single-project UI connection to the existing Orchestra runtime.

use orchestra_agent_api::{AuthStatus, ReasoningEffort, SandboxPolicy};
use orchestra_events::{AgentEvent, AgentKind, EventEnvelope};
use orchestra_protocol::{
    AgentSummary, AgoraRoundSummary, AgoraTurnSummary, ApplyWorktreeParams, CancelTaskParams,
    EffortLevel, ExecutionMode, GraphNodeSummary, InitializeParams, InitializeResult,
    MAX_FRAME_BYTES, MAX_PROMPT_BYTES, PROTOCOL_VERSION, Request, SandboxMode, StartAgoraParams,
    StartPlanParams, StartTaskParams, TaskCancelled, TaskEvent, TaskStarted, WorktreeApplied,
};
use orchestra_runtime::{
    AgoraProgress, AgoraRequest, AgoraRoundKind, OrchestraRuntime, PlanRunOptions, RunTaskRequest,
};
use orchestra_sandbox::WorktreeManager;
use orchestra_scheduler::{FailurePolicy, SchedulerConfig, SchedulerEvent};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::{io, path::PathBuf, sync::Arc, time::Duration};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct RunFinished {
    session_id: Option<String>,
    text: Option<String>,
    error: Option<String>,
}

struct RunningTask {
    id: Uuid,
    cancel: CancellationToken,
    handle: JoinHandle<RunFinished>,
    /// True only for `tasks/start` where `EventBus` deltas map directly to `TaskEvent::Text`.
    stream_bus_events: bool,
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

fn map_sandbox(mode: Option<SandboxMode>) -> SandboxPolicy {
    match mode.unwrap_or(SandboxMode::ReadOnly) {
        SandboxMode::ReadOnly => SandboxPolicy::ReadOnly,
        SandboxMode::WorkspaceWrite => SandboxPolicy::WorkspaceWrite,
    }
}

fn map_effort(effort: Option<EffortLevel>) -> Option<ReasoningEffort> {
    effort.map(|e| match e {
        EffortLevel::Low => ReasoningEffort::Low,
        EffortLevel::Medium => ReasoningEffort::Medium,
        EffortLevel::High => ReasoningEffort::High,
        EffortLevel::Max => ReasoningEffort::Max,
    })
}

fn resolve_agent(runtime: &OrchestraRuntime, raw: &str) -> Result<AgentKind, RpcError> {
    runtime
        .registered_agents()
        .into_iter()
        .find(|kind| kind.as_str() == raw)
        .ok_or_else(|| RpcError(-32602, format!("unknown agent: {raw}")))
}

fn validate_prompt(prompt: &str) -> Result<(), RpcError> {
    if prompt.trim().is_empty() || prompt.len() > MAX_PROMPT_BYTES {
        return Err(RpcError(
            -32602,
            "prompt must contain 1 to 65536 UTF-8 bytes".into(),
        ));
    }
    Ok(())
}

fn parse_session_id(raw: Option<String>) -> Result<Option<Uuid>, RpcError> {
    match raw.filter(|s| !s.trim().is_empty()) {
        Some(sid) => Uuid::parse_str(sid.trim())
            .map(Some)
            .map_err(|_| RpcError(-32602, "invalid session_id".into())),
        None => Ok(None),
    }
}

/// Fast local heuristic for `ExecutionMode::Auto`: avoids planning overhead on simple
/// conversational turns while escalating multi-part or parallelizable engineering tasks.
fn should_auto_plan(prompt: &str) -> bool {
    let lower = prompt.to_ascii_lowercase();
    let explicit_cues = [
        "en paralelo",
        "in parallel",
        "multiagente",
        "multi-agent",
        "varios agentes",
        "por un lado",
        "y además",
        "y ademas",
        "paso 1",
        "step 1",
    ];
    if explicit_cues.iter().any(|cue| lower.contains(cue)) {
        return true;
    }

    let list_lines = prompt
        .lines()
        .map(str::trim_start)
        .filter(|line| {
            line.starts_with("- ")
                || line.starts_with("* ")
                || line.starts_with("1.")
                || line.starts_with("2.")
                || line.starts_with("3.")
        })
        .count();
    if list_lines >= 2 {
        return true;
    }

    let action_verbs = [
        "implementa",
        "crea",
        "construye",
        "refactor",
        "añade",
        "anade",
        "migra",
        "implement",
        "build",
        "create",
        "migrate",
    ];
    let has_action = action_verbs.iter().any(|verb| lower.contains(verb));
    let has_split = lower.contains(" y ") || lower.contains(" and ") || lower.contains(';');
    prompt.chars().count() >= 140 && has_action && has_split
}

#[allow(clippy::too_many_arguments)]
async fn execute_validated_plan(
    task_runtime: Arc<OrchestraRuntime>,
    mut validated: orchestra_planner::ValidatedPlan,
    user_prompt: String,
    work_dir: PathBuf,
    run_id_str: String,
    session_id: Option<Uuid>,
    sandbox: SandboxPolicy,
    use_worktrees: bool,
    max_concurrency: usize,
    max_per_agent: Option<usize>,
    idle_timeout_ms: Option<u64>,
    enforce_file_scope: bool,
    model: Option<String>,
    effort: Option<ReasoningEffort>,
    side_tx: mpsc::UnboundedSender<TaskEvent>,
    task_cancel: CancellationToken,
) -> RunFinished {
    for task in &mut validated.plan.tasks {
        task.sandbox = sandbox;
    }

    let mut wave_by_id: HashMap<String, u32> = HashMap::new();
    for (wave_idx, wave) in validated.waves.iter().enumerate() {
        for tid in wave {
            wave_by_id.insert(tid.clone(), wave_idx as u32);
        }
    }
    let nodes: Vec<GraphNodeSummary> = validated
        .plan
        .tasks
        .iter()
        .map(|t| GraphNodeSummary {
            id: t.id.clone(),
            title: t.title.clone(),
            dependencies: t.dependencies.clone(),
            affected_files: t.affected_files.clone(),
            wave: wave_by_id.get(&t.id).copied().unwrap_or(0),
        })
        .collect();

    let _ = side_tx.send(TaskEvent::GraphStarted {
        run_id: run_id_str.clone(),
        goal: validated.plan.goal.clone(),
        nodes,
    });

    let (obs_tx, mut obs_rx) = mpsc::unbounded_channel::<SchedulerEvent>();
    let relay_tx = side_tx.clone();
    let relay_rid = run_id_str.clone();
    let relay = tokio::spawn(async move {
        while let Some(ev) = obs_rx.recv().await {
            match ev {
                SchedulerEvent::TaskAttemptStarted { task_id, .. } => {
                    let _ = relay_tx.send(TaskEvent::GraphNodeUpdated {
                        run_id: relay_rid.clone(),
                        node_id: task_id,
                        state: "running".into(),
                        agent: None,
                        delta: None,
                        output: None,
                        error: None,
                        worktree: None,
                        result_commit: None,
                    });
                }
                SchedulerEvent::TaskAgentAssigned { task_id, agent, .. } => {
                    let _ = relay_tx.send(TaskEvent::GraphNodeUpdated {
                        run_id: relay_rid.clone(),
                        node_id: task_id,
                        state: "running".into(),
                        agent: Some(agent.to_string()),
                        delta: None,
                        output: None,
                        error: None,
                        worktree: None,
                        result_commit: None,
                    });
                }
                SchedulerEvent::TaskActivity {
                    task_id,
                    event: AgentEvent::TextDelta { text },
                } => {
                    let _ = relay_tx.send(TaskEvent::GraphNodeUpdated {
                        run_id: relay_rid.clone(),
                        node_id: task_id,
                        state: "running".into(),
                        agent: None,
                        delta: Some(text),
                        output: None,
                        error: None,
                        worktree: None,
                        result_commit: None,
                    });
                }
                SchedulerEvent::TaskFinished { record } => {
                    let state_str = format!("{:?}", record.state).to_ascii_lowercase();
                    let _ = relay_tx.send(TaskEvent::GraphNodeUpdated {
                        run_id: relay_rid.clone(),
                        node_id: record.task_id,
                        state: state_str,
                        agent: record.assigned_agent.map(|a| a.to_string()),
                        delta: None,
                        output: record.output,
                        error: record.error,
                        worktree: record.worktree.map(|p| p.display().to_string()),
                        result_commit: record.result_commit,
                    });
                }
                _ => {}
            }
        }
    });

    let cfg = SchedulerConfig {
        max_concurrency,
        default_max_retries: 1,
        default_timeout_secs: Some(300),
        failure_policy: FailurePolicy::ContinueIndependent,
        default_idle_timeout_ms: idle_timeout_ms,
        ..SchedulerConfig::default()
    };
    let opts = PlanRunOptions {
        use_worktrees,
        max_per_agent,
        conversation_mode: false,
        enforce_file_scope,
        model,
        reasoning_effort: effort,
        observer: Some(obs_tx),
    };
    let exec_res = task_runtime
        .execute_plan_with(&validated, work_dir.clone(), cfg, opts, task_cancel)
        .await;
    let _ = relay.await;

    match exec_res {
        Ok(report) => {
            let done = report
                .tasks
                .iter()
                .filter(|t| t.state == orchestra_scheduler::ScheduledTaskState::Completed)
                .count();
            let mut details = vec![format!(
                "Plan multiagente ({}): {done}/{} nodos ({} ms).",
                validated.plan.goal,
                report.tasks.len(),
                report.duration_ms
            )];
            for task in &report.tasks {
                let agent_name = task
                    .assigned_agent
                    .as_ref()
                    .map(AgentKind::as_str)
                    .unwrap_or("unassigned");
                let snippet = task
                    .error
                    .as_deref()
                    .or(task.output.as_deref())
                    .unwrap_or("")
                    .chars()
                    .take(180)
                    .collect::<String>();
                details.push(format!(
                    "- {} [{:?} / {}]: {}",
                    task.task_id, task.state, agent_name, snippet
                ));
            }
            let files_changed: Vec<String> = validated
                .plan
                .tasks
                .iter()
                .flat_map(|t| t.affected_files.iter().cloned())
                .collect();
            let primary_agent = report
                .tasks
                .iter()
                .find_map(|t| t.assigned_agent.clone())
                .unwrap_or(AgentKind::Codex);
            let recorded_sid = task_runtime
                .record_orchestra_turn(
                    session_id,
                    work_dir,
                    primary_agent,
                    user_prompt,
                    details.join("\n"),
                    report.duration_ms,
                    files_changed,
                )
                .await
                .ok()
                .map(|id| id.to_string())
                .or_else(|| session_id.map(|id| id.to_string()));

            let summary = format!(
                "Plan completado: {done}/{} nodos ({} ms).",
                report.tasks.len(),
                report.duration_ms
            );
            RunFinished {
                session_id: recorded_sid,
                text: Some(summary),
                error: if report.succeeded {
                    None
                } else {
                    Some("Algunas tareas del grafo han fallado.".into())
                },
            }
        }
        Err(err) => RunFinished {
            session_id: session_id.map(|id| id.to_string()),
            text: None,
            error: Some(err.to_string()),
        },
    }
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
    side_tx: &mpsc::UnboundedSender<TaskEvent>,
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
                        known_models: diag.capabilities.known_models,
                    }
                })
                .collect();
            Ok(json!(agents))
        }
        "tasks/start" => {
            let start: StartTaskParams = params(request.params)?;
            validate_prompt(&start.prompt)?;
            if running.is_some() {
                return Err(RpcError(-32001, "a task is already running".into()));
            }
            let forced_agent = match start.agent {
                Some(agent) if !agent.trim().is_empty() => {
                    Some(resolve_agent(runtime, agent.trim())?)
                }
                _ => None,
            };
            let model = start
                .model
                .filter(|m| !m.trim().is_empty())
                .map(|m| m.trim().to_string());
            let effort = map_effort(start.effort);
            let session_id = parse_session_id(start.session_id)?;
            let sandbox = map_sandbox(start.sandbox);
            let mode = start.mode.unwrap_or(ExecutionMode::Single);
            let use_worktrees = start
                .use_worktrees
                .unwrap_or(sandbox == SandboxPolicy::WorkspaceWrite);
            let max_concurrency = start.max_concurrency.unwrap_or(3).clamp(1, 8) as usize;
            let idle_timeout_ms = start
                .idle_timeout_secs
                .filter(|&s| s > 0)
                .map(|s| u64::from(s).saturating_mul(1_000));
            let enforce_file_scope = start.enforce_file_scope.unwrap_or(true);

            let id = Uuid::new_v4();
            let run_id_str = id.to_string();
            let cancel = CancellationToken::new();
            let task_runtime = Arc::clone(runtime);
            let task_cancel = cancel.clone();
            let work_dir = workspace.to_path_buf();
            let side_tx = side_tx.clone();
            let prompt_text = start.prompt;

            let handle = tokio::spawn(async move {
                let try_plan = match mode {
                    ExecutionMode::Single => false,
                    ExecutionMode::Parallel => true,
                    ExecutionMode::Auto => should_auto_plan(&prompt_text),
                };

                if try_plan {
                    let _ = side_tx.send(TaskEvent::Status {
                        run_id: run_id_str.clone(),
                        message: if mode == ExecutionMode::Auto {
                            "Evaluando si conviene paralelizar en grafo…".into()
                        } else {
                            "Planificando grafo multiagente…".into()
                        },
                    });
                    match task_runtime
                        .plan_task_with_session(
                            &prompt_text,
                            work_dir.clone(),
                            forced_agent.clone(),
                            session_id,
                            task_cancel.clone(),
                        )
                        .await
                    {
                        Ok(validated)
                            if mode == ExecutionMode::Parallel || validated.plan.tasks.len() >= 2 =>
                        {
                            return execute_validated_plan(
                                task_runtime,
                                validated,
                                prompt_text,
                                work_dir,
                                run_id_str,
                                session_id,
                                sandbox,
                                use_worktrees,
                                max_concurrency,
                                None,
                                idle_timeout_ms,
                                enforce_file_scope,
                                model,
                                effort,
                                side_tx,
                                task_cancel,
                            )
                            .await;
                        }
                        Ok(_) => {
                            let _ = side_tx.send(TaskEvent::Status {
                                run_id: run_id_str.clone(),
                                message: "Ejecutando directamente con 1 agente…".into(),
                            });
                        }
                        Err(err) if mode == ExecutionMode::Parallel => {
                            return RunFinished {
                                session_id: session_id.map(|s| s.to_string()),
                                text: None,
                                error: Some(err.to_string()),
                            };
                        }
                        Err(_) => {
                            // In Auto mode, fall back cleanly to single-agent execution.
                            let _ = side_tx.send(TaskEvent::Status {
                                run_id: run_id_str.clone(),
                                message: "Ejecutando directamente con 1 agente…".into(),
                            });
                        }
                    }
                }

                let mut req = RunTaskRequest::new(prompt_text, work_dir);
                req.forced_agent = forced_agent;
                req.model = model;
                req.reasoning_effort = effort;
                req.session_id = session_id;
                req.task_id = Some(id);
                req.sandbox = sandbox;
                req.timeout_secs = Some(300);

                match task_runtime.execute(req, task_cancel).await {
                    Ok(out) => RunFinished {
                        session_id: Some(out.session_id.to_string()),
                        text: Some(out.result.final_text),
                        error: None,
                    },
                    Err(err) => RunFinished {
                        session_id: session_id.map(|s| s.to_string()),
                        text: None,
                        error: Some(err.to_string()),
                    },
                }
            });
            *running = Some(RunningTask {
                id,
                cancel,
                handle,
                stream_bus_events: true,
            });
            Ok(json!(TaskStarted {
                run_id: id.to_string()
            }))
        }
        "agora/start" => {
            let start: StartAgoraParams = params(request.params)?;
            validate_prompt(&start.prompt)?;
            if running.is_some() {
                return Err(RpcError(-32001, "a task is already running".into()));
            }
            let rounds = start.rounds.unwrap_or(2).clamp(1, 5) as usize;
            let moderator = match start.moderator {
                Some(m) if !m.trim().is_empty() => Some(resolve_agent(runtime, m.trim())?),
                _ => None,
            };
            let session_id = parse_session_id(start.session_id)?;
            let proposal_text = start.prompt.clone();
            let mut req = AgoraRequest::new(start.prompt, workspace.to_path_buf());
            req.rounds = rounds;
            req.moderator = moderator;
            req.reasoning_effort = map_effort(start.effort);
            req.session_id = session_id;
            // Ágora is strictly read-only deliberation and never modifies project files.
            req.synthesize = true;
            req.min_agents = 1;

            let id = Uuid::new_v4();
            let run_id_str = id.to_string();
            let cancel = CancellationToken::new();
            let task_runtime = Arc::clone(runtime);
            let task_cancel = cancel.clone();
            let work_dir = workspace.to_path_buf();
            let side_tx = side_tx.clone();
            let handle = tokio::spawn(async move {
                let tx_prog = side_tx.clone();
                let rid_prog = run_id_str.clone();
                let result = task_runtime
                    .run_agora_with_progress(req, task_cancel, move |ev| {
                        let msg = match ev {
                            AgoraProgress::ParticipantsResolved { participants, .. } => {
                                format!("Ágora · Participantes: {}", participants.len())
                            }
                            AgoraProgress::RoundStarted {
                                round,
                                total_rounds,
                                kind,
                                participants,
                            } => {
                                let label = match kind {
                                    AgoraRoundKind::Opening => "posturas iniciales",
                                    AgoraRoundKind::Rebuttal => "réplicas cruzadas",
                                };
                                format!(
                                    "Ágora · Ronda {round}/{total_rounds} ({label}, {} agentes)…",
                                    participants.len()
                                )
                            }
                            AgoraProgress::ContributionFinished {
                                round,
                                agent,
                                succeeded,
                                ..
                            } => {
                                if succeeded {
                                    format!("Ágora · {agent} respondió en ronda {round}")
                                } else {
                                    format!("Ágora · {agent} falló en ronda {round}")
                                }
                            }
                            AgoraProgress::SynthesisStarted { moderator } => {
                                format!("Ágora · Sintetizando consenso con {moderator}…")
                            }
                            AgoraProgress::SynthesisFinished { moderator, .. } => {
                                format!("Ágora · Síntesis completada ({moderator})")
                            }
                        };
                        let _ = tx_prog.send(TaskEvent::Status {
                            run_id: rid_prog.clone(),
                            message: msg,
                        });
                    })
                    .await;

                match result {
                    Ok(report) => {
                        let synthesis_text = report
                            .synthesis
                            .as_ref()
                            .map(|s| s.summary.clone())
                            .unwrap_or_else(|| {
                                report
                                    .rounds
                                    .last()
                                    .and_then(|r| {
                                        r.contributions
                                            .iter()
                                            .find(|c| c.succeeded)
                                            .map(|c| c.response.clone())
                                    })
                                    .unwrap_or_default()
                            });
                        let moderator_kind = report
                            .synthesis
                            .as_ref()
                            .map(|s| s.moderator.clone())
                            .or_else(|| report.participants.first().cloned())
                            .unwrap_or(AgentKind::Codex);
                        let moderator_name = report
                            .synthesis
                            .as_ref()
                            .map(|s| s.moderator.to_string());
                        let rounds_summary: Vec<AgoraRoundSummary> = report
                            .rounds
                            .iter()
                            .map(|r| AgoraRoundSummary {
                                round: r.round as u32,
                                kind: match r.kind {
                                    AgoraRoundKind::Opening => "opening".into(),
                                    AgoraRoundKind::Rebuttal => "rebuttal".into(),
                                },
                                contributions: r
                                    .contributions
                                    .iter()
                                    .map(|c| AgoraTurnSummary {
                                        agent: c.agent.to_string(),
                                        succeeded: c.succeeded,
                                        response: c.response.clone(),
                                        error: c.error.clone(),
                                        duration_ms: c.duration_ms.min(u32::MAX as u64) as u32,
                                    })
                                    .collect(),
                            })
                            .collect();
                        let _ = side_tx.send(TaskEvent::AgoraCompleted {
                            run_id: run_id_str.clone(),
                            proposal: report.proposal,
                            participants: report
                                .participants
                                .iter()
                                .map(ToString::to_string)
                                .collect(),
                            moderator: moderator_name,
                            synthesis: synthesis_text.clone(),
                            rounds: rounds_summary,
                        });
                        let recorded_sid = task_runtime
                            .record_orchestra_turn(
                                session_id,
                                work_dir,
                                moderator_kind,
                                format!("[Ágora] {proposal_text}"),
                                synthesis_text.clone(),
                                report.duration_ms,
                                Vec::new(),
                            )
                            .await
                            .ok()
                            .map(|sid| sid.to_string())
                            .or_else(|| session_id.map(|sid| sid.to_string()));
                        RunFinished {
                            session_id: recorded_sid,
                            text: Some(synthesis_text),
                            error: None,
                        }
                    }
                    Err(err) => RunFinished {
                        session_id: session_id.map(|sid| sid.to_string()),
                        text: None,
                        error: Some(err.to_string()),
                    },
                }
            });
            *running = Some(RunningTask {
                id,
                cancel,
                handle,
                stream_bus_events: false,
            });
            Ok(json!(TaskStarted {
                run_id: id.to_string()
            }))
        }
        "plan/start" => {
            let start: StartPlanParams = params(request.params)?;
            validate_prompt(&start.prompt)?;
            if running.is_some() {
                return Err(RpcError(-32001, "a task is already running".into()));
            }
            let planner_agent = match start.planner_agent {
                Some(a) if !a.trim().is_empty() => Some(resolve_agent(runtime, a.trim())?),
                _ => None,
            };
            let session_id = parse_session_id(start.session_id)?;
            let sandbox = map_sandbox(start.sandbox);
            let use_worktrees = start
                .use_worktrees
                .unwrap_or(sandbox == SandboxPolicy::WorkspaceWrite);
            let max_concurrency = start.max_concurrency.unwrap_or(3).clamp(1, 8) as usize;
            let max_per_agent = start.max_per_agent.map(|n| n.clamp(1, 4) as usize);
            let idle_timeout_ms = start
                .idle_timeout_secs
                .filter(|&s| s > 0)
                .map(|s| u64::from(s).saturating_mul(1_000));
            let enforce_file_scope = start.enforce_file_scope.unwrap_or(true);
            let model = start.model.filter(|m| !m.trim().is_empty());
            let effort = map_effort(start.effort);

            let id = Uuid::new_v4();
            let run_id_str = id.to_string();
            let cancel = CancellationToken::new();
            let task_runtime = Arc::clone(runtime);
            let task_cancel = cancel.clone();
            let work_dir = workspace.to_path_buf();
            let side_tx = side_tx.clone();
            let prompt_text = start.prompt;

            let handle = tokio::spawn(async move {
                let _ = side_tx.send(TaskEvent::Status {
                    run_id: run_id_str.clone(),
                    message: "Planificando grafo multiagente…".into(),
                });

                let validated = match task_runtime
                    .plan_task_with_session(
                        &prompt_text,
                        work_dir.clone(),
                        planner_agent,
                        session_id,
                        task_cancel.clone(),
                    )
                    .await
                {
                    Ok(v) => v,
                    Err(err) => {
                        return RunFinished {
                            session_id: session_id.map(|s| s.to_string()),
                            text: None,
                            error: Some(err.to_string()),
                        };
                    }
                };

                execute_validated_plan(
                    task_runtime,
                    validated,
                    prompt_text,
                    work_dir,
                    run_id_str,
                    session_id,
                    sandbox,
                    use_worktrees,
                    max_concurrency,
                    max_per_agent,
                    idle_timeout_ms,
                    enforce_file_scope,
                    model,
                    effort,
                    side_tx,
                    task_cancel,
                )
                .await
            });

            *running = Some(RunningTask {
                id,
                cancel,
                handle,
                stream_bus_events: false,
            });
            Ok(json!(TaskStarted {
                run_id: id.to_string()
            }))
        }
        "worktrees/apply" => {
            if running.is_some() {
                return Err(RpcError(-32001, "a task is already running".into()));
            }
            let apply: ApplyWorktreeParams = params(request.params)?;
            if apply.target.trim().is_empty() {
                return Err(RpcError(-32602, "target cannot be empty".into()));
            }
            let default_mgr = WorktreeManager::new(workspace.join(".orchestra").join("worktrees"));
            let mgr = runtime.worktrees().unwrap_or(&default_mgr);
            let sha = mgr
                .apply_commit_to_repo(workspace, apply.target.trim())
                .map_err(|err| RpcError(-32002, err.to_string()))?;
            Ok(json!(WorktreeApplied { applied_sha: sha }))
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
    let (side_tx, mut side_rx) = mpsc::unbounded_channel::<TaskEvent>();
    let mut initialized = false;
    let mut running: Option<RunningTask> = None;
    let mut frame = Vec::new();
    let result = async {
        loop {
            let remaining = MAX_FRAME_BYTES + 1 - frame.len();
            let mut limited_input = (&mut input).take(remaining as u64);
            let listen_bus = running.as_ref().is_some_and(|r| r.stream_bus_events);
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
                    let reply = match dispatch(request, &mut initialized, &runtime, &workspace, &mut running, &side_tx).await {
                        Ok(value) => json!({"jsonrpc":"2.0", "id":id,"result":value}),
                        Err(RpcError(code, message)) => error_response(id, code, message),
                    };
                    write_json(&mut output, &reply).await?;
                }
                Some(ev) = side_rx.recv() => {
                    notify(&mut output, ev).await?;
                }
                event = events.recv(), if listen_bus => {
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
                    while let Ok(ev) = side_rx.try_recv() {
                        notify(&mut output, ev).await?;
                    }
                    if run.stream_bus_events {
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
                    }
                    let (session_id, text, error) = match finished {
                        Ok(out) => (out.session_id, out.text, out.error),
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
