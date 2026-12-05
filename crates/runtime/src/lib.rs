//! Core `OrchestraRuntime` coordinating adapters, routing (deterministic & LinUCB bandit),
//! structured planning, Tokio DAG scheduling, Git worktree isolation, deterministic validation,
//! native Codex-style Markdown memory, multi-agent Ágora debates, sessions, and EventBus.

pub mod agora;

pub use agora::{
    AgoraContribution, AgoraError, AgoraProgress, AgoraReport, AgoraRequest, AgoraRound,
    AgoraRoundKind, AgoraSkippedAgent, AgoraSynthesis, MAX_AGORA_ROUNDS, build_opening_prompt,
    build_rebuttal_prompt, build_synthesis_prompt, format_agora_report_markdown,
};

use chrono::Utc;
use futures::future::{BoxFuture, join_all};
use orchestra_agent_api::{
    AgentBackend, AgentDiagnostics, AgentError, ApprovalContext, ApprovalDecision,
    ApprovalHandler, ApprovalRequest, LoginInstruction, ReasoningEffort, SandboxPolicy,
    TaskExecutionRequest, TaskExecutionResult, TaskKind,
};
use orchestra_agent_antigravity::AntigravityAdapter;
use orchestra_agent_claude::ClaudeAdapter;
use orchestra_agent_codex::CodexAdapter;
use orchestra_events::{AgentEvent, AgentKind, EventBus, EventEnvelope};
use orchestra_memory::{
    MarkdownMemoryStore, MemoryConfig, MemoryError, MemoryStore, SessionMemoryInput,
};
use orchestra_planner::{
    PlannerError, ValidatedPlan, build_planning_prompt, parse_and_validate_plan,
};
use orchestra_router::{
    AgentCandidate, AgentSelector, LinUcbBanditRouter, RouterConfig, RouterError, RoutingDecision,
    RoutingRequest, WeightedDeterministicRouter,
};
use orchestra_sandbox::{
    AuditLog, ManagedWorktree, PolicyDecision, PolicyEngine, PolicyEvaluation, SandboxError,
    WorktreeManager,
};
use orchestra_scheduler::{
    DagScheduler, ScheduleReport, SchedulerConfig, SchedulerError, SchedulerEvent,
    SchedulerObserver, TaskAttemptContext, TaskAttemptFailure, TaskAttemptSuccess, TaskRunner,
};
use orchestra_sessions::{ConversationTurn, OrchestraSession, SessionError, SessionManager};
use orchestra_validator::{ValidationPipeline, ValidationReport, ValidatorError};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thiserror::Error;
use tokio::sync::{RwLock, broadcast, mpsc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("agent '{0}' is not registered in the runtime")]
    UnknownAgent(AgentKind),

    #[error("agent error: {0}")]
    Agent(#[from] AgentError),

    #[error("routing error: {0}")]
    Router(#[from] RouterError),

    #[error("session error: {0}")]
    Session(#[from] SessionError),

    #[error("planner error: {0}")]
    Planner(#[from] PlannerError),

    #[error("scheduler error: {0}")]
    Scheduler(#[from] SchedulerError),

    #[error("sandbox error: {0}")]
    Sandbox(#[from] SandboxError),

    #[error("validator error: {0}")]
    Validator(#[from] ValidatorError),

    #[error("memory error: {0}")]
    Memory(#[from] MemoryError),

    #[error("agora error: {0}")]
    Agora(#[from] AgoraError),
}

/// High-level request submitted by a CLI or IDE client to execute a task.
#[derive(Debug, Clone)]
pub struct RunTaskRequest {
    /// Id used for this run's `EventEnvelope`s, so a caller can pick its events off the bus.
    /// Generated when `None`.
    pub task_id: Option<Uuid>,
    pub prompt: String,
    pub working_dir: PathBuf,
    pub task_kind: TaskKind,
    /// Optional explicit agent override; if `None`, the router selects automatically.
    pub forced_agent: Option<AgentKind>,
    /// Soft user preference passed to the router when `forced_agent` is `None`.
    pub preferred_agent: Option<AgentKind>,
    /// Agents explicitly excluded (used by DAG scheduler for failure reassignment).
    pub excluded_agents: Vec<AgentKind>,
    pub model: Option<String>,
    pub reasoning_effort: Option<ReasoningEffort>,
    pub sandbox: SandboxPolicy,
    /// When true, require real OS-level sandboxing and reject adapters that cannot guarantee it.
    pub require_os_sandbox: bool,
    pub session_id: Option<Uuid>,
    pub timeout_secs: Option<u64>,
    pub allow_unknown_auth: bool,
    /// Whether to inject bounded `memory_summary.md` (<10 KB) on fresh sessions.
    pub inject_memory_summary: bool,
    /// Optional per-task write scope (`affected_files`). When set, live approval handlers
    /// (`PolicyApprovalHandler`) deny file changes outside these paths before writing.
    pub allowed_write_paths: Option<Vec<String>>,
}

impl RunTaskRequest {
    pub fn new(prompt: impl Into<String>, working_dir: PathBuf) -> Self {
        Self {
            task_id: None,
            prompt: prompt.into(),
            working_dir,
            task_kind: TaskKind::General,
            forced_agent: None,
            preferred_agent: None,
            excluded_agents: Vec::new(),
            model: None,
            reasoning_effort: None,
            sandbox: SandboxPolicy::default(),
            require_os_sandbox: false,
            session_id: None,
            timeout_secs: None,
            allow_unknown_auth: true,
            inject_memory_summary: true,
            allowed_write_paths: None,
        }
    }
}

/// Options for [`OrchestraRuntime::execute_plan_with`].
#[derive(Debug, Clone)]
pub struct PlanRunOptions {
    /// Run each task in its own Git worktree (with automatic snapshot propagation `A -> B`).
    pub use_worktrees: bool,
    /// Maximum number of tasks a single provider works on at the same time. The router still
    /// picks the best agent for each task, among providers that have a free slot; when all
    /// suitable providers are busy, the task waits. `None` means no per-provider limit.
    pub max_per_agent: Option<usize>,
    /// Send each task's description to the agent unchanged, as an independent conversation,
    /// instead of the structured "Task [...]" prompt used for planned work.
    pub conversation_mode: bool,
    /// Enforce declared `affected_files` as a write boundary (live via `PolicyApprovalHandler`
    /// and post-execution Scope Gate on worktrees). Defaults to `true`.
    pub enforce_file_scope: bool,
    /// Optional model override forwarded to tasks in the plan.
    pub model: Option<String>,
    /// Optional reasoning effort forwarded to tasks in the plan.
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Receives live progress, including agent activity per task.
    pub observer: Option<SchedulerObserver>,
}

impl Default for PlanRunOptions {
    fn default() -> Self {
        Self {
            use_worktrees: false,
            max_per_agent: None,
            conversation_mode: false,
            enforce_file_scope: true,
            model: None,
            reasoning_effort: None,
            observer: None,
        }
    }
}

/// Complete outcome of a task run through the runtime.
#[derive(Debug, Clone)]
pub struct RunTaskOutcome {
    pub session_id: Uuid,
    pub routing_decision: Option<RoutingDecision>,
    pub result: TaskExecutionResult,
}

/// Central provider-agnostic multi-agent orchestrator runtime.
pub struct OrchestraRuntime {
    backends: HashMap<AgentKind, Arc<dyn AgentBackend>>,
    router: Arc<RwLock<Box<dyn AgentSelector>>>,
    router_state_path: Option<PathBuf>,
    sessions: Arc<RwLock<SessionManager>>,
    memory: Option<Arc<RwLock<Box<dyn MemoryStore>>>>,
    policy: PolicyEngine,
    audit_log: Arc<RwLock<AuditLog>>,
    task_write_scopes: Arc<RwLock<HashMap<Uuid, Vec<String>>>>,
    worktrees: Option<WorktreeManager>,
    event_bus: EventBus,
}

impl OrchestraRuntime {
    /// Build a runtime pre-populated with Codex, Claude Code and Antigravity adapters.
    ///
    /// Gemini CLI is not registered: Google no longer serves personal accounts through it, so it
    /// was removed from the app. Its adapter crate stays in the workspace, unused.
    ///
    /// When `storage_dir` is provided, sessions are stored there and sibling directories
    /// (`memories`, `worktrees`, `router_profiles.toml`, `audit.jsonl`) are initialized automatically.
    pub fn with_default_backends(storage_dir: Option<PathBuf>) -> Result<Self, RuntimeError> {
        let mut runtime = Self::empty(storage_dir, RouterConfig::default())?;
        runtime.register_backend(Arc::new(CodexAdapter::new()));
        runtime.register_backend(Arc::new(ClaudeAdapter::new()));
        runtime.register_backend(Arc::new(AntigravityAdapter::new()));
        Ok(runtime)
    }

    /// Build an empty runtime (useful for custom adapter sets or isolated tests).
    pub fn empty(
        storage_dir: Option<PathBuf>,
        router_config: RouterConfig,
    ) -> Result<Self, RuntimeError> {
        let (sessions, memory, audit_log, worktrees, router_state_path, initial_router) =
            match storage_dir {
                Some(sessions_dir) => {
                    let base = sessions_dir
                        .parent()
                        .map(PathBuf::from)
                        .unwrap_or_else(|| sessions_dir.clone());
                    let sess = SessionManager::with_storage_dir(sessions_dir)?;
                    let mem_store: Box<dyn MemoryStore> = Box::new(MarkdownMemoryStore::open(
                        base.join("memories"),
                        MemoryConfig::default(),
                    )?);
                    let audit = AuditLog::with_file(base.join("audit.jsonl"))?;
                    let wt = WorktreeManager::new(base.join("worktrees"));
                    let router_path = base.join("router_profiles.toml");
                    let router = if router_path.exists() {
                        match WeightedDeterministicRouter::load_from_path(&router_path) {
                            Ok(loaded) => loaded,
                            Err(err) => {
                                tracing::warn!(
                                    "failed to load router profiles from {}: {err}; using defaults",
                                    router_path.display()
                                );
                                WeightedDeterministicRouter::new(router_config)
                            }
                        }
                    } else {
                        WeightedDeterministicRouter::new(router_config)
                    };
                    (
                        sess,
                        Some(Arc::new(RwLock::new(mem_store))),
                        audit,
                        Some(wt),
                        Some(router_path),
                        router,
                    )
                }
                None => (
                    SessionManager::in_memory(),
                    None,
                    AuditLog::in_memory(),
                    None,
                    None,
                    WeightedDeterministicRouter::new(router_config),
                ),
            };

        Ok(Self {
            backends: HashMap::new(),
            router: Arc::new(RwLock::new(Box::new(initial_router))),
            router_state_path,
            sessions: Arc::new(RwLock::new(sessions)),
            memory,
            policy: PolicyEngine::default(),
            audit_log: Arc::new(RwLock::new(audit_log)),
            task_write_scopes: Arc::new(RwLock::new(HashMap::new())),
            worktrees,
            event_bus: EventBus::default(),
        })
    }

    pub fn register_backend(&mut self, backend: Arc<dyn AgentBackend>) {
        self.backends.insert(backend.kind(), backend);
    }

    /// Approval handler backed by this runtime's `PolicyEngine`, recording every decision in the
    /// audit log and enforcing per-task `affected_files` write scopes when registered.
    pub fn approval_handler(&self) -> Arc<dyn ApprovalHandler> {
        Arc::new(PolicyApprovalHandler {
            policy: self.policy.clone(),
            audit_log: Arc::clone(&self.audit_log),
            task_write_scopes: Arc::clone(&self.task_write_scopes),
        })
    }

    /// Replace the Codex backend with one that uses `codex app-server`, so that each command and
    /// file change Codex wants to make is checked against the `PolicyEngine` first.
    pub fn enable_codex_app_server(&mut self) {
        let adapter = CodexAdapter::new().with_app_server(self.approval_handler());
        self.register_backend(Arc::new(adapter));
    }

    /// Switch the active agent selector (e.g. to `LinUcbBanditRouter`).
    pub async fn set_selector(&self, selector: Box<dyn AgentSelector>) {
        let mut guard = self.router.write().await;
        *guard = selector;
    }

    /// Convenience helper to activate the Contextual Multi-Armed Bandit router.
    pub async fn enable_bandit_router(&self, alpha: f64) {
        self.set_selector(Box::new(LinUcbBanditRouter::new(alpha)))
            .await;
    }

    /// Plug in a custom `MemoryStore` implementation (native Markdown or future hybrid/MCP).
    pub fn set_memory_store(&mut self, store: Box<dyn MemoryStore>) {
        self.memory = Some(Arc::new(RwLock::new(store)));
    }

    pub fn memory(&self) -> Option<Arc<RwLock<Box<dyn MemoryStore>>>> {
        self.memory.clone()
    }

    pub fn policy(&self) -> &PolicyEngine {
        &self.policy
    }

    pub fn worktrees(&self) -> Option<&WorktreeManager> {
        self.worktrees.as_ref()
    }

    pub fn registered_agents(&self) -> Vec<AgentKind> {
        let mut kinds: Vec<AgentKind> = self.backends.keys().cloned().collect();
        kinds.sort();
        kinds
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<EventEnvelope> {
        self.event_bus.subscribe()
    }

    pub fn event_bus(&self) -> &EventBus {
        &self.event_bus
    }

    pub fn login_instruction(&self, agent: &AgentKind) -> Result<LoginInstruction, RuntimeError> {
        let backend = self
            .backends
            .get(agent)
            .ok_or_else(|| RuntimeError::UnknownAgent(agent.clone()))?;
        Ok(backend.login_instruction())
    }

    /// Probe all registered CLI adapters concurrently for installation and auth state.
    pub async fn detect_all(&self) -> Vec<AgentDiagnostics> {
        let mut backends: Vec<Arc<dyn AgentBackend>> = self.backends.values().cloned().collect();
        backends.sort_by_key(|b| b.kind());

        let futures = backends.into_iter().map(|backend| async move {
            let availability = backend.detect().await.unwrap_or_else(|err| {
                orchestra_agent_api::CliAvailability::missing(err.to_string())
            });
            let auth = if availability.installed {
                backend.auth_status().await.unwrap_or_else(|err| {
                    orchestra_agent_api::AuthStatus::Unknown {
                        reason: err.to_string(),
                    }
                })
            } else {
                orchestra_agent_api::AuthStatus::Unauthenticated {
                    reason: Some("CLI not installed".to_string()),
                }
            };
            AgentDiagnostics {
                agent: backend.kind(),
                display_name: backend.display_name().to_string(),
                availability,
                auth,
                capabilities: backend.capabilities(),
                login: backend.login_instruction(),
            }
        });

        join_all(futures).await
    }

    /// Evaluate the active router against live detected CLI candidates.
    pub async fn route_task(
        &self,
        request: &RoutingRequest,
        session_id: Option<Uuid>,
    ) -> Result<RoutingDecision, RuntimeError> {
        let diagnostics = self.detect_all().await;
        let active_bindings = if let Some(sid) = session_id {
            let sessions = self.sessions.read().await;
            sessions
                .get(sid)
                .map(|s| s.provider_bindings.keys().cloned().collect::<Vec<_>>())
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let candidates: Vec<AgentCandidate> = diagnostics
            .into_iter()
            .map(|diag| AgentCandidate {
                has_active_session: active_bindings.contains(&diag.agent),
                agent: diag.agent,
                availability: diag.availability,
                auth: diag.auth,
                capabilities: diag.capabilities,
            })
            .collect();

        let router = self.router.read().await;
        Ok(router.select(request, &candidates)?)
    }

    pub async fn list_sessions(&self) -> Vec<OrchestraSession> {
        self.sessions.read().await.list()
    }

    pub async fn get_session(&self, id: Uuid) -> Option<OrchestraSession> {
        self.sessions.read().await.get(id).cloned()
    }

    /// Delegate structured task planning to any available (or explicit) agent and validate the DAG.
    pub async fn plan_task(
        &self,
        user_request: &str,
        working_dir: PathBuf,
        planner_agent: Option<AgentKind>,
        cancel: CancellationToken,
    ) -> Result<ValidatedPlan, RuntimeError> {
        self.plan_task_with_session(user_request, working_dir, planner_agent, None, cancel)
            .await
    }

    /// Delegate structured task planning while optionally injecting context from an active session.
    pub async fn plan_task_with_session(
        &self,
        user_request: &str,
        working_dir: PathBuf,
        planner_agent: Option<AgentKind>,
        session_id: Option<Uuid>,
        cancel: CancellationToken,
    ) -> Result<ValidatedPlan, RuntimeError> {
        let memory_summary = self.load_memory_summary_text().await;
        let session_context = match session_id {
            Some(sid) => self.session_context_summary(sid, 6).await,
            None => None,
        };
        let prompt = build_planning_prompt(
            user_request,
            session_context.as_deref(),
            memory_summary.as_deref(),
        );

        let mut req = RunTaskRequest::new(prompt, working_dir);
        req.task_kind = TaskKind::Architecture;
        req.forced_agent = planner_agent;
        req.sandbox = SandboxPolicy::ReadOnly;
        req.inject_memory_summary = false;

        let outcome = self.execute(req, cancel).await?;
        let validated = parse_and_validate_plan(&outcome.result.final_text)?;
        Ok(validated)
    }

    /// Return a compact summary of recent turns in `session_id`, if present.
    pub async fn session_context_summary(
        &self,
        session_id: Uuid,
        max_recent_turns: usize,
    ) -> Option<String> {
        self.sessions
            .read()
            .await
            .build_context_summary(session_id, max_recent_turns)
    }

    /// Record a completed Ágora or Multiagente orchestration step into a shared Orchestra session
    /// so follow-up chat or planning turns retain full continuity.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_orchestra_turn(
        &self,
        session_id: Option<Uuid>,
        working_dir: PathBuf,
        agent: AgentKind,
        prompt: String,
        response: String,
        duration_ms: u64,
        files_changed: Vec<String>,
    ) -> Result<Uuid, RuntimeError> {
        let sid = session_id.unwrap_or_else(Uuid::new_v4);
        let mut sessions = self.sessions.write().await;
        if sessions.get(sid).is_none() {
            sessions.create_session_with_id(sid, working_dir, None)?;
        }
        sessions.record_turn(
            sid,
            ConversationTurn {
                task_id: Uuid::new_v4(),
                agent,
                prompt,
                response,
                timestamp: Utc::now(),
                duration_ms,
                usage: None,
                files_changed,
                requires_handoff: true,
            },
        )?;
        Ok(sid)
    }

    /// Execute a validated DAG plan concurrently via `DagScheduler`, with automatic cross-provider
    /// reassignment on failure and optional Git worktree isolation per task.
    pub async fn execute_plan(
        self: &Arc<Self>,
        validated: &ValidatedPlan,
        working_dir: PathBuf,
        config: SchedulerConfig,
        use_worktrees: bool,
        cancel: CancellationToken,
    ) -> Result<ScheduleReport, RuntimeError> {
        let options = PlanRunOptions {
            use_worktrees,
            ..PlanRunOptions::default()
        };
        self.execute_plan_with(validated, working_dir, config, options, cancel)
            .await
    }

    /// Like [`Self::execute_plan`], with per-provider limits, conversation mode and live progress.
    pub async fn execute_plan_with(
        self: &Arc<Self>,
        validated: &ValidatedPlan,
        working_dir: PathBuf,
        config: SchedulerConfig,
        options: PlanRunOptions,
        cancel: CancellationToken,
    ) -> Result<ScheduleReport, RuntimeError> {
        let use_worktrees = options.use_worktrees;
        // Isolation was requested: refuse the whole plan up front rather than letting any task
        // fall back to editing the shared working directory.
        if use_worktrees {
            let wt_mgr = self.worktrees().ok_or_else(|| {
                SandboxError::Worktree(
                    "worktree isolation requested, but this runtime has no storage directory \
                     for managed worktrees"
                        .to_string(),
                )
            })?;
            wt_mgr.ensure_source_ready(&working_dir)?;
        }

        let runner = Arc::new(RuntimeTaskRunner {
            runtime: Arc::clone(self),
            working_dir,
            use_worktrees,
            conversation_mode: options.conversation_mode,
            enforce_file_scope: options.enforce_file_scope,
            model: options.model.clone(),
            reasoning_effort: options.reasoning_effort,
            slots: Arc::new(AgentSlots::new(options.max_per_agent)),
            observer: options.observer.clone(),
        });
        let mut scheduler = DagScheduler::new(config);
        if let Some(observer) = options.observer {
            scheduler = scheduler.with_observer(observer);
        }
        Ok(scheduler.execute(validated, runner, cancel).await?)
    }

    /// Run a deterministic `ValidationPipeline` (compilation, tests, static analysis, diff, assertions).
    pub async fn validate(
        &self,
        pipeline: &ValidationPipeline,
        cancel: CancellationToken,
    ) -> Result<ValidationReport, RuntimeError> {
        Ok(pipeline.run(cancel).await?)
    }

    /// Execute a single task end-to-end: resolve session, select agent, inject bounded memory
    /// summary on fresh sessions, stream normalized events, record turn + memory, and update router.
    pub async fn execute(
        &self,
        request: RunTaskRequest,
        cancel: CancellationToken,
    ) -> Result<RunTaskOutcome, RuntimeError> {
        // 1. Validate existing session (if requested) or reserve a new session ID in memory.
        //    New sessions are only persisted on disk once the first turn completes successfully,
        //    so failed routing/auth/execution never leaves orphan 0-turn session files behind.
        let is_new_session = request.session_id.is_none();
        let session_id = match request.session_id {
            Some(existing) => {
                if self.sessions.read().await.get(existing).is_none() {
                    return Err(RuntimeError::Session(SessionError::NotFound(existing)));
                }
                existing
            }
            None => Uuid::new_v4(),
        };

        // 2. Select agent (explicit override or active router).
        let (selected_agent, routing_decision) = if let Some(forced) = request.forced_agent.clone()
        {
            (forced, None)
        } else {
            let mut routing_req = RoutingRequest::for_task(request.task_kind);
            routing_req.preferred_agent = request.preferred_agent.clone();
            routing_req.preferred_model = request.model.clone();
            routing_req.excluded_agents = request.excluded_agents.clone();
            routing_req.require_native_sandbox = request.require_os_sandbox;
            routing_req.allow_unknown_auth = request.allow_unknown_auth;
            let decision = self
                .route_task(&routing_req, request.session_id)
                .await?;
            (decision.selected.clone(), Some(decision))
        };

        let backend = self
            .backends
            .get(&selected_agent)
            .cloned()
            .ok_or_else(|| RuntimeError::UnknownAgent(selected_agent.clone()))?;

        // 3. Audit task dispatch.
        {
            let mut audit = self.audit_log.write().await;
            let _ = audit.record(
                Some(selected_agent.clone()),
                "execute_task",
                request.working_dir.display().to_string(),
                PolicyDecision::Allow,
                format!("task_kind={}", request.task_kind),
            );
        }

        // 4. Look up existing provider binding, build handoff prompt, and inject bounded memory summary.
        let (provider_session_id, mut effective_prompt) = if is_new_session {
            (None, request.prompt.clone())
        } else {
            let sessions = self.sessions.read().await;
            let existing_provider_id = sessions
                .get(session_id)
                .and_then(|s| s.provider_session_id(&selected_agent).map(str::to_string));
            let prompt = sessions.build_handoff_prompt(
                session_id,
                &selected_agent,
                &request.prompt,
                4,
            )?;
            (existing_provider_id, prompt)
        };

        if is_new_session
            && request.inject_memory_summary
            && let Some(summary) = self.load_memory_summary_text().await
        {
            effective_prompt = format!(
                "========= MEMORY_SUMMARY BEGINS =========\n{}\n========= MEMORY_SUMMARY ENDS =========\n\n{}",
                summary.trim(),
                effective_prompt
            );
        }

        // 5. Bridge adapter events into the central broadcast `EventBus`.
        let task_id = request.task_id.unwrap_or_else(Uuid::new_v4);
        let (tx, mut rx) = mpsc::channel::<AgentEvent>(256);
        let bus = self.event_bus.clone();
        let agent_for_task = selected_agent.clone();
        let session_str = session_id.to_string();

        let forwarder = tokio::spawn(async move {
            let mut files_changed: Vec<String> = Vec::new();
            while let Some(event) = rx.recv().await {
                if let AgentEvent::FileChanged { changes, .. } = &event {
                    for change in changes {
                        if !files_changed.contains(&change.path) {
                            files_changed.push(change.path.clone());
                        }
                    }
                }
                bus.publish(EventEnvelope::new(
                    task_id,
                    Some(session_str.clone()),
                    agent_for_task.clone(),
                    event,
                ));
            }
            files_changed
        });

        let exec_request = TaskExecutionRequest {
            task_id,
            prompt: effective_prompt,
            working_dir: request.working_dir.clone(),
            provider_session_id,
            model: request.model.clone(),
            reasoning_effort: request.reasoning_effort,
            sandbox: request.sandbox,
            require_os_sandbox: request.require_os_sandbox,
            timeout_secs: request.timeout_secs,
            extra_args: Vec::new(),
        };

        let has_scope = request
            .allowed_write_paths
            .as_ref()
            .is_some_and(|p| !p.is_empty());
        if let Some(paths) = request.allowed_write_paths.clone().filter(|p| !p.is_empty()) {
            self.task_write_scopes.write().await.insert(task_id, paths);
        }

        let exec_result = backend.execute_task(exec_request, tx, cancel).await;
        if has_scope {
            self.task_write_scopes.write().await.remove(&task_id);
        }
        let files_changed = forwarder.await.unwrap_or_default();

        match exec_result {
            Ok(result) => {
                // Record empirical performance in the router and persist across restarts.
                self.record_and_persist_router_outcome(
                    &selected_agent,
                    request.task_kind,
                    true,
                    result.duration_ms,
                    result.rate_limited,
                )
                .await;

                // Persist new session (if first turn), provider binding, and turn history.
                {
                    let mut sessions = self.sessions.write().await;
                    if sessions.get(session_id).is_none() {
                        sessions.create_session_with_id(
                            session_id,
                            request.working_dir.clone(),
                            None,
                        )?;
                    }
                    if let Some(pid) = &result.provider_session_id {
                        sessions.bind_provider_session(
                            session_id,
                            selected_agent.clone(),
                            pid.clone(),
                            request.model.clone(),
                        )?;
                    }
                    sessions.record_turn(
                        session_id,
                        ConversationTurn {
                            task_id,
                            agent: selected_agent.clone(),
                            prompt: request.prompt.clone(),
                            response: result.final_text.clone(),
                            timestamp: Utc::now(),
                            duration_ms: result.duration_ms,
                            usage: result.usage.clone(),
                            files_changed: files_changed.clone(),
                            requires_handoff: false,
                        },
                    )?;
                }

                // Phase 1 memory extraction: record rollout summary if memory store is configured.
                if let Some(mem) = &self.memory {
                    let project_scope = request
                        .working_dir
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("workspace")
                        .to_string();
                    let mut guard = mem.write().await;
                    let _ = guard.record_session_memory(SessionMemoryInput {
                        session_id: session_id.to_string(),
                        project_scope,
                        agent: selected_agent,
                        slug_hint: None,
                        summary: result.final_text.clone(),
                        raw_memory: format!(
                            "Prompt: {}\n\nResponse: {}",
                            request.prompt, result.final_text
                        ),
                        key_files: files_changed,
                    });
                }

                Ok(RunTaskOutcome {
                    session_id,
                    routing_decision,
                    result,
                })
            }
            Err(err) => {
                let rate_limited = matches!(err, AgentError::RateLimited { .. });
                let is_cancelled = matches!(err, AgentError::Cancelled { .. });
                if !is_cancelled {
                    self.record_and_persist_router_outcome(
                        &selected_agent,
                        request.task_kind,
                        false,
                        0,
                        rate_limited,
                    )
                    .await;
                }
                Err(RuntimeError::Agent(err))
            }
        }
    }

    async fn record_and_persist_router_outcome(
        &self,
        agent: &AgentKind,
        task_kind: TaskKind,
        success: bool,
        latency_ms: u64,
        rate_limited: bool,
    ) {
        let snapshot = {
            let mut router = self.router.write().await;
            router.record_outcome(agent, task_kind, success, latency_ms, rate_limited);
            router.snapshot_toml()
        };

        if let (Some(path), Some(toml_str)) = (&self.router_state_path, snapshot)
            && let Ok(parsed) = WeightedDeterministicRouter::from_toml_str(&toml_str)
            && let Err(err) = parsed.save_to_path(path)
        {
            tracing::warn!(
                "failed to persist router profiles to {}: {err}",
                path.display()
            );
        }
    }

    async fn load_memory_summary_text(&self) -> Option<String> {
        let mem = self.memory.as_ref()?;
        let guard = mem.read().await;
        guard.load_summary().ok().flatten()
    }
}

struct RuntimeTaskRunner {
    runtime: Arc<OrchestraRuntime>,
    working_dir: PathBuf,
    use_worktrees: bool,
    conversation_mode: bool,
    enforce_file_scope: bool,
    model: Option<String>,
    reasoning_effort: Option<ReasoningEffort>,
    slots: Arc<AgentSlots>,
    observer: Option<SchedulerObserver>,
}

/// Counts tasks in progress per provider to enforce `PlanRunOptions::max_per_agent`.
struct AgentSlots {
    max_per_agent: Option<usize>,
    in_use: std::sync::Mutex<HashMap<AgentKind, usize>>,
    released: tokio::sync::Notify,
}

impl AgentSlots {
    fn new(max_per_agent: Option<usize>) -> Self {
        Self {
            max_per_agent: max_per_agent.map(|m| m.max(1)),
            in_use: std::sync::Mutex::new(HashMap::new()),
            released: tokio::sync::Notify::new(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<AgentKind, usize>> {
        self.in_use
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Providers that have no free slot right now.
    fn saturated(&self) -> Vec<AgentKind> {
        let Some(max) = self.max_per_agent else {
            return Vec::new();
        };
        self.lock()
            .iter()
            .filter(|(_, n)| **n >= max)
            .map(|(agent, _)| agent.clone())
            .collect()
    }

    fn try_acquire(self: &Arc<Self>, agent: &AgentKind) -> Option<AgentSlotGuard> {
        let mut in_use = self.lock();
        let count = in_use.entry(agent.clone()).or_insert(0);
        if self.max_per_agent.is_some_and(|max| *count >= max) {
            return None;
        }
        *count += 1;
        Some(AgentSlotGuard {
            slots: Arc::clone(self),
            agent: agent.clone(),
        })
    }
}

/// Frees the provider slot when the attempt ends, waking tasks waiting for one.
struct AgentSlotGuard {
    slots: Arc<AgentSlots>,
    agent: AgentKind,
}

impl Drop for AgentSlotGuard {
    fn drop(&mut self) {
        {
            let mut in_use = self.slots.lock();
            if let Some(count) = in_use.get_mut(&self.agent) {
                *count = count.saturating_sub(1);
            }
        }
        self.slots.released.notify_waiters();
    }
}

fn routing_failure(err: RuntimeError) -> TaskAttemptFailure {
    TaskAttemptFailure {
        agent: None,
        message: err.to_string(),
        retryable: false,
        rate_limited: false,
    }
}

fn send_progress(observer: &Option<SchedulerObserver>, event: SchedulerEvent) {
    if let Some(tx) = observer {
        let _ = tx.send(event);
    }
}

impl TaskRunner for RuntimeTaskRunner {
    fn run_attempt(
        &self,
        ctx: TaskAttemptContext,
        cancel: CancellationToken,
    ) -> BoxFuture<'static, Result<TaskAttemptSuccess, TaskAttemptFailure>> {
        let runtime = Arc::clone(&self.runtime);
        let base_dir = self.working_dir.clone();
        let use_worktrees = self.use_worktrees;
        let conversation_mode = self.conversation_mode;
        let enforce_file_scope = self.enforce_file_scope;
        let model = self.model.clone();
        let reasoning_effort = self.reasoning_effort;
        let slots = Arc::clone(&self.slots);
        let observer = self.observer.clone();

        Box::pin(async move {
            // Pick the agent here (rather than inside `execute`) so a provider slot can be
            // reserved and the choice reported before the work starts.
            let (agent, _slot) = loop {
                let released = slots.released.notified();
                tokio::pin!(released);
                released.as_mut().enable();

                let saturated = slots.saturated();
                let mut routing = RoutingRequest::for_task(ctx.task.task_kind);
                routing.excluded_agents = ctx.excluded_agents.clone();
                for agent in &saturated {
                    if !routing.excluded_agents.contains(agent) {
                        routing.excluded_agents.push(agent.clone());
                    }
                }
                match runtime.route_task(&routing, None).await {
                    Ok(decision) => {
                        if let Some(guard) = slots.try_acquire(&decision.selected) {
                            break (decision.selected, guard);
                        }
                        // Another task took the last slot meanwhile: route again.
                    }
                    Err(err) if saturated.is_empty() => return Err(routing_failure(err)),
                    Err(_) => {
                        // Every suitable provider is busy: wait for one to free a slot.
                        tokio::select! {
                            _ = cancel.cancelled() => {
                                return Err(TaskAttemptFailure {
                                    agent: None,
                                    message: "cancelled while waiting for a free agent".to_string(),
                                    retryable: false,
                                    rate_limited: false,
                                });
                            }
                            _ = &mut released => {}
                        }
                    }
                }
            };
            send_progress(
                &observer,
                SchedulerEvent::TaskAgentAssigned {
                    task_id: ctx.task.id.clone(),
                    attempt: ctx.attempt,
                    agent: agent.clone(),
                },
            );

            // Optional Git worktree isolation for concurrent tasks. When isolation was requested,
            // a task never runs in the shared working directory: it fails instead.
            // If upstream dependencies produced snapshot commits, inherit them (`base_ref` + merge)
            // so `A creates file -> B uses file` works seamlessly across isolated worktrees.
            let mut merged_upstream = false;
            let (isolated_wt, scope_baseline_wt) = if use_worktrees {
                let mut upstream_entries: Vec<(&String, &String)> =
                    ctx.dependency_commits.iter().collect();
                upstream_entries.sort_by_key(|(k, _)| *k);
                let mut upstream_shas: Vec<String> = Vec::new();
                for (_, sha) in upstream_entries {
                    if !upstream_shas.contains(sha) {
                        upstream_shas.push(sha.clone());
                    }
                }
                let base_ref = upstream_shas.first().map(String::as_str);

                let created = match runtime.worktrees() {
                    Some(wt_mgr) => wt_mgr.create(&base_dir, Some(&ctx.task.id), base_ref),
                    None => Err(SandboxError::Worktree(
                        "runtime has no managed worktree directory".to_string(),
                    )),
                };
                match created {
                    Ok(wt) => {
                        let mut scope_wt = wt.clone();
                        if upstream_shas.len() > 1
                            && let Some(wt_mgr) = runtime.worktrees()
                        {
                            if let Err(err) = wt_mgr.merge_commits(&wt, &upstream_shas[1..]) {
                                let _ = wt_mgr.remove(&base_dir, &wt.root, true);
                                return Err(TaskAttemptFailure {
                                    agent: None,
                                    message: format!(
                                        "could not merge upstream worktree changes for task '{}': {err}",
                                        ctx.task.id
                                    ),
                                    retryable: false,
                                    rate_limited: false,
                                });
                            }
                            merged_upstream = true;
                            if let Ok(post_merge_head) = wt_mgr.head_sha(&wt.root) {
                                scope_wt.head_sha = post_merge_head;
                            }
                        }
                        (Some(wt), Some(scope_wt))
                    }
                    Err(err) => {
                        // `execute_plan` already verified the repository, so what remains is
                        // most likely transient (e.g. a Git lock); allow a retry.
                        return Err(TaskAttemptFailure {
                            agent: None,
                            message: format!(
                                "could not create an isolated worktree for task '{}': {err}; \
                                 refusing to run it in the shared working directory",
                                ctx.task.id
                            ),
                            retryable: true,
                            rate_limited: false,
                        });
                    }
                }
            } else {
                (None, None)
            };
            let task_cwd = isolated_wt
                .as_ref()
                .map(|wt| wt.root.clone())
                .unwrap_or_else(|| base_dir.clone());

            let mut prompt = if conversation_mode {
                ctx.task.description.clone()
            } else {
                format!(
                    "Task [{}]: {}\n\nInstructions:\n{}",
                    ctx.task.id, ctx.task.title, ctx.task.description
                )
            };
            if !ctx.dependency_outputs.is_empty() {
                prompt.push_str("\n\nOutputs from upstream tasks:\n");
                let mut deps: Vec<(&String, &String)> = ctx.dependency_outputs.iter().collect();
                deps.sort_by_key(|(k, _)| *k);
                for (dep_id, out) in deps {
                    prompt.push_str(&format!("- [{dep_id}]: {out}\n"));
                }
            }
            if !ctx.task.acceptance_criteria.is_empty() {
                prompt.push_str("\nAcceptance criteria:\n");
                for c in &ctx.task.acceptance_criteria {
                    prompt.push_str(&format!("- {c}\n"));
                }
            }

            let run_id = Uuid::new_v4();
            let mut req = RunTaskRequest::new(prompt, task_cwd);
            req.task_id = Some(run_id);
            req.task_kind = ctx.task.task_kind;
            req.sandbox = ctx.task.sandbox;
            req.timeout_secs = ctx.task.timeout_secs;
            req.excluded_agents = ctx.excluded_agents;
            req.forced_agent = Some(agent);
            req.model = model;
            req.reasoning_effort = reasoning_effort;
            if enforce_file_scope && !ctx.task.affected_files.is_empty() {
                req.allowed_write_paths = Some(ctx.task.affected_files.clone());
            }

            // Feed the RTOS progress watchdog on every streamed event for this attempt
            // and relay activity to the observer when present.
            let heartbeat = ctx.heartbeat;
            heartbeat.kick();
            let mut bus = runtime.subscribe_events();
            let forward = |env: EventEnvelope| {
                if env.task_id == run_id {
                    heartbeat.kick();
                    if let Some(tx) = &observer {
                        let _ = tx.send(SchedulerEvent::TaskActivity {
                            task_id: ctx.task.id.clone(),
                            event: env.event,
                        });
                    }
                }
            };
            let exec = runtime.execute(req, cancel);
            tokio::pin!(exec);
            let outcome = loop {
                tokio::select! {
                    out = &mut exec => break out,
                    msg = bus.recv() => match msg {
                        Ok(env) => forward(env),
                        Err(broadcast::error::RecvError::Lagged(_)) => heartbeat.kick(),
                        Err(broadcast::error::RecvError::Closed) => break exec.await,
                    },
                }
            };
            // `execute` publishes every event before returning; drain what is left.
            while let Ok(env) = bus.try_recv() {
                forward(env);
            }

            // Layer A Scope Gate: if the task declared `affected_files` and ran in an isolated
            // worktree, verify it did not modify files outside its declared scope before snapshotting.
            if let (Ok(ok), Some(scope_wt), Some(wt_mgr)) =
                (&outcome, scope_baseline_wt.as_ref(), runtime.worktrees())
                && enforce_file_scope
                && !ctx.task.affected_files.is_empty()
            {
                match wt_mgr.out_of_scope_files(scope_wt, &ctx.task.affected_files) {
                    Ok(violations) if !violations.is_empty() => {
                        let kept_path = isolated_wt
                            .map(|wt| wt.root)
                            .unwrap_or_else(|| scope_wt.root.clone());
                        return Err(TaskAttemptFailure {
                            agent: Some(ok.result.agent.clone()),
                            message: format!(
                                "task '{}' modified files outside declared affected_files ({}): {}; \
                                 worktree kept for inspection in {}",
                                ctx.task.id,
                                ctx.task.affected_files.join(", "),
                                violations.join(", "),
                                kept_path.display()
                            ),
                            retryable: true,
                            rate_limited: false,
                        });
                    }
                    Err(err) => {
                        tracing::warn!(
                            "scope gate could not inspect worktree {}: {err}",
                            scope_wt.root.display()
                        );
                    }
                    _ => {}
                }
            }

            // Snapshot any worktree changes into a local detached commit so downstream dependent
            // tasks inherit these files automatically without touching the user's main branch.
            let mut result_commit = None;
            if outcome.is_ok()
                && let (Some(wt), Some(wt_mgr)) = (isolated_wt.as_ref(), runtime.worktrees())
            {
                let msg = format!("orchestra(task:{})", ctx.task.id);
                match wt_mgr.commit_snapshot(wt, &msg) {
                    Ok(sha) => result_commit = sha,
                    Err(err) => {
                        tracing::warn!(
                            "failed to create worktree snapshot commit for {}: {err}",
                            ctx.task.id
                        );
                    }
                }
            }

            // Keep the worktree whenever it holds work (or merged upstream work) for the user to
            // review; only discard worktrees the task left completely untouched.
            let kept_worktree = match (isolated_wt, runtime.worktrees()) {
                (Some(wt), Some(wt_mgr)) => {
                    if merged_upstream || result_commit.is_some() {
                        Some(wt.root)
                    } else {
                        keep_or_discard_worktree(wt_mgr, &base_dir, wt)
                    }
                }
                _ => None,
            };

            match outcome {
                Ok(ok) => Ok(TaskAttemptSuccess {
                    agent: ok.result.agent,
                    output: ok.result.final_text,
                    duration_ms: ok.result.duration_ms,
                    worktree: kept_worktree,
                    result_commit,
                    session_id: Some(ok.session_id),
                }),
                Err(err) => {
                    let (agent, retryable, rate_limited) = match &err {
                        RuntimeError::Agent(AgentError::RateLimited { agent, .. }) => {
                            (Some(agent.clone()), true, true)
                        }
                        RuntimeError::Agent(AgentError::ExecutionFailed { agent, .. }) => {
                            (Some(agent.clone()), true, false)
                        }
                        RuntimeError::Agent(AgentError::Timeout { agent, .. }) => {
                            (Some(agent.clone()), true, false)
                        }
                        RuntimeError::Agent(AgentError::Cancelled { agent }) => {
                            (Some(agent.clone()), false, false)
                        }
                        RuntimeError::Agent(AgentError::NotAuthenticated { agent, .. }) => {
                            (Some(agent.clone()), true, false)
                        }
                        _ => (None, false, false),
                    };
                    let message = match &kept_worktree {
                        Some(path) => {
                            format!("{err}; partial changes kept for review in {}", path.display())
                        }
                        None => err.to_string(),
                    };
                    Err(TaskAttemptFailure {
                        agent,
                        message,
                        retryable,
                        rate_limited,
                    })
                }
            }
        })
    }
}

/// Remove `wt` only when the task left nothing in it; otherwise return its path so the user can
/// review and merge it. Any doubt (Git errors, a refused removal) keeps the worktree.
fn keep_or_discard_worktree(
    wt_mgr: &WorktreeManager,
    base_dir: &Path,
    wt: ManagedWorktree,
) -> Option<PathBuf> {
    match wt_mgr.has_pending_work(&wt) {
        Ok(false) => {
            // Without `--force`, Git itself refuses to delete a worktree with changes.
            if let Err(err) = wt_mgr.remove(base_dir, &wt.root, false) {
                tracing::warn!("could not remove clean worktree {}: {err}", wt.root.display());
                return Some(wt.root);
            }
            None
        }
        Ok(true) => Some(wt.root),
        Err(err) => {
            tracing::warn!(
                "could not inspect worktree {}; keeping it: {err}",
                wt.root.display()
            );
            Some(wt.root)
        }
    }
}

/// [`ApprovalHandler`] that applies the runtime's [`PolicyEngine`] (plus per-task write scopes)
/// to agent approval requests.
struct PolicyApprovalHandler {
    policy: PolicyEngine,
    audit_log: Arc<RwLock<AuditLog>>,
    task_write_scopes: Arc<RwLock<HashMap<Uuid, Vec<String>>>>,
}

impl PolicyApprovalHandler {
    /// Most restrictive evaluation wins: `Deny` over `Prompt` over `Allow`.
    fn evaluate(
        &self,
        ctx: &ApprovalContext,
        request: &ApprovalRequest,
        allowed_write_paths: Option<&[String]>,
    ) -> PolicyEvaluation {
        let evaluations: Vec<PolicyEvaluation> = match request {
            ApprovalRequest::Command { command, .. } => {
                vec![self.policy.evaluate_command(command)]
            }
            ApprovalRequest::FileChange { paths, .. } => paths
                .iter()
                .map(|path| match allowed_write_paths {
                    Some(scope) if !scope.is_empty() => {
                        self.policy
                            .evaluate_write_scope(&ctx.workspace_root, path, scope)
                    }
                    _ => self.policy.evaluate_path(&ctx.workspace_root, path),
                })
                .collect(),
        };
        let rank = |d: PolicyDecision| match d {
            PolicyDecision::Allow => 0,
            PolicyDecision::Prompt => 1,
            PolicyDecision::Deny => 2,
        };
        evaluations
            .into_iter()
            .max_by_key(|e| rank(e.decision))
            .unwrap_or(PolicyEvaluation {
                decision: PolicyDecision::Deny,
                matched_rule: None,
                reason: "empty approval request".to_string(),
            })
    }
}

impl ApprovalHandler for PolicyApprovalHandler {
    fn decide<'a>(
        &'a self,
        ctx: &'a ApprovalContext,
        request: &'a ApprovalRequest,
    ) -> BoxFuture<'a, ApprovalDecision> {
        Box::pin(async move {
            let scope = {
                let scopes = self.task_write_scopes.read().await;
                scopes.get(&ctx.task_id).cloned()
            };
            let evaluation = self.evaluate(ctx, request, scope.as_deref());
            let operation = match request {
                ApprovalRequest::Command { .. } => "approve_command",
                ApprovalRequest::FileChange { .. } => "approve_file_change",
            };
            {
                let mut audit = self.audit_log.write().await;
                let _ = audit.record(
                    Some(ctx.agent.clone()),
                    operation,
                    request.summary(),
                    evaluation.decision,
                    format!("task_id={} reason={}", ctx.task_id, evaluation.reason),
                );
            }
            match evaluation.decision {
                PolicyDecision::Allow => ApprovalDecision::Approve,
                PolicyDecision::Prompt => ApprovalDecision::Deny {
                    reason: format!(
                        "needs human confirmation, which is not available during a task: {}",
                        evaluation.reason
                    ),
                },
                PolicyDecision::Deny => ApprovalDecision::Deny {
                    reason: evaluation.reason,
                },
            }
        })
    }
}
