//! Tokio-based DAG task scheduler inspired by RTOS resource scheduling:
//! concurrency limits, atomic multi-resource RwLocks over `affected_files`,
//! DAG priority inheritance, anti-starvation aging, progress watchdogs,
//! retries, timeouts, cancellation, failure recovery, and cross-agent reassignment.

use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use orchestra_agent_api::SandboxPolicy;
use orchestra_events::{AgentEvent, AgentKind};
use orchestra_executor::backoff;
use orchestra_planner::{PlannedTask, ValidatedPlan};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::{Notify, Semaphore, mpsc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum SchedulerError {
    #[error("scheduler cannot run an empty plan")]
    EmptyPlan,

    #[error("scheduler aborted by cancellation")]
    Cancelled,
}

/// Controls how the scheduler reacts when a task fails permanently after all retries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailurePolicy {
    /// Cancel all in-flight tasks and abort remaining work immediately.
    FailFast,
    /// Skip only tasks that transitively depend on the failed task; keep independent branches running.
    #[default]
    ContinueIndependent,
}

fn default_true() -> bool {
    true
}

fn default_aging_threshold() -> u32 {
    2
}

/// Configuration for a `DagScheduler` run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulerConfig {
    pub max_concurrency: usize,
    pub default_max_retries: u32,
    pub default_timeout_secs: Option<u64>,
    pub failure_policy: FailurePolicy,
    /// Optional cap on retry backoff delay (useful in fast tests).
    pub max_backoff_ms: Option<u64>,
    /// Enforce deadlock-free atomic RwLocks on each task's `affected_files`:
    /// multiple `ReadOnly` readers may run concurrently, while writers acquire exclusive access.
    #[serde(default = "default_true")]
    pub enforce_resource_locks: bool,
    /// Propagate downstream high/critical priorities upwards through the DAG to prevent
    /// priority inversion on prerequisites.
    #[serde(default = "default_true")]
    pub enable_priority_inheritance: bool,
    /// Number of scheduling deferrals needed to boost a waiting task's priority by +1 (`0` disables aging).
    #[serde(default = "default_aging_threshold")]
    pub aging_threshold: u32,
    /// Optional RTOS progress watchdog in milliseconds: cancels & retries an attempt if no
    /// heartbeat arrives within this idle window, even before `default_timeout_secs` expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_idle_timeout_ms: Option<u64>,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            max_concurrency: 3,
            default_max_retries: 1,
            default_timeout_secs: None,
            failure_policy: FailurePolicy::ContinueIndependent,
            max_backoff_ms: Some(5_000),
            enforce_resource_locks: true,
            enable_priority_inheritance: true,
            aging_threshold: default_aging_threshold(),
            default_idle_timeout_ms: None,
        }
    }
}

/// Lock-free progress heartbeat fed by runners (e.g. on every streamed `AgentEvent`)
/// to keep the RTOS idle watchdog alive while a task makes forward progress.
#[derive(Debug, Clone)]
pub struct TaskHeartbeat {
    inner: Arc<HeartbeatInner>,
}

#[derive(Debug)]
struct HeartbeatInner {
    started: Instant,
    last_kick_ms: AtomicU64,
    notify: Notify,
}

impl Default for TaskHeartbeat {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskHeartbeat {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(HeartbeatInner {
                started: Instant::now(),
                last_kick_ms: AtomicU64::new(0),
                notify: Notify::new(),
            }),
        }
    }

    /// Record forward progress on the current attempt (resets the idle watchdog timer).
    pub fn kick(&self) {
        let elapsed_ms = self.inner.started.elapsed().as_millis() as u64;
        self.inner.last_kick_ms.store(elapsed_ms, Ordering::Release);
        self.inner.notify.notify_waiters();
    }

    /// Duration elapsed since the most recent `kick()` (or attempt start).
    pub fn elapsed_since_last_kick(&self) -> Duration {
        let now_ms = self.inner.started.elapsed().as_millis() as u64;
        let last_ms = self.inner.last_kick_ms.load(Ordering::Acquire);
        Duration::from_millis(now_ms.saturating_sub(last_ms))
    }

    /// Resolves once `idle_timeout` passes without any `kick()`.
    pub async fn wait_for_stall(&self, idle_timeout: Duration) {
        loop {
            let notified = self.inner.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            let idle = self.elapsed_since_last_kick();
            if idle >= idle_timeout {
                return;
            }
            let remaining = idle_timeout.saturating_sub(idle);
            tokio::select! {
                _ = &mut notified => continue,
                _ = tokio::time::sleep(remaining) => {
                    if self.elapsed_since_last_kick() >= idle_timeout {
                        return;
                    }
                }
            }
        }
    }
}

/// Context handed to the runner callback for each attempt of a scheduled task.
#[derive(Debug, Clone)]
pub struct TaskAttemptContext {
    pub plan_id: Uuid,
    pub task: PlannedTask,
    pub attempt: u32,
    /// Agents that already failed or hit rate limits on prior attempts of this task,
    /// enabling the runtime to reassign the task to a different eligible provider.
    pub excluded_agents: Vec<AgentKind>,
    /// Outputs produced by direct upstream dependency tasks (`dep_id -> summary/output`).
    pub dependency_outputs: HashMap<String, String>,
    /// Upstream Git snapshot commits to inherit when running in isolated worktrees
    /// (`task_id -> commit_sha`), including transitive commits across read-only intermediaries.
    pub dependency_commits: HashMap<String, String>,
    /// Progress watchdog handle: call `heartbeat.kick()` whenever the task emits activity.
    pub heartbeat: TaskHeartbeat,
}

/// Successful result of one task execution attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskAttemptSuccess {
    pub agent: AgentKind,
    pub output: String,
    pub duration_ms: u64,
    /// Isolated worktree kept for review because the task left changes in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<PathBuf>,
    /// Snapshot commit SHA capturing this task's worktree changes for downstream inheritance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_commit: Option<String>,
    /// Orchestra session holding the conversation, so it can be continued later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Uuid>,
}

/// Error returned by a task attempt, indicating whether retry/reassignment is appropriate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskAttemptFailure {
    pub agent: Option<AgentKind>,
    pub message: String,
    pub retryable: bool,
    pub rate_limited: bool,
}

/// Final terminal state of a scheduled task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduledTaskState {
    Completed,
    Failed,
    Skipped,
    Cancelled,
}

/// Per-task report entry recorded in `ScheduleReport`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRunRecord {
    pub task_id: String,
    pub title: String,
    pub state: ScheduledTaskState,
    pub attempts: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assigned_agent: Option<AgentKind>,
    #[serde(default)]
    pub reassigned_from: Vec<AgentKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Isolated worktree holding the task's changes, kept for the user to review and merge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<PathBuf>,
    /// Snapshot commit SHA capturing this task's worktree changes for downstream inheritance/apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_commit: Option<String>,
    /// Orchestra session holding the conversation, so it can be continued later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Uuid>,
    pub duration_ms: u64,
}

/// Aggregated report returned when the DAG completes or halts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleReport {
    pub plan_id: Uuid,
    pub goal: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
    pub duration_ms: u64,
    pub succeeded: bool,
    pub tasks: Vec<TaskRunRecord>,
}

/// Summary of one task announced when a plan starts, so observers can draw the whole map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedTaskSummary {
    pub task_id: String,
    pub title: String,
    pub dependencies: Vec<String>,
}

/// Live progress of a plan run, for user interfaces. Emitted as it happens; the final
/// `ScheduleReport` remains the authoritative result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SchedulerEvent {
    PlanStarted {
        plan_id: Uuid,
        goal: String,
        max_concurrency: usize,
        tasks: Vec<PlannedTaskSummary>,
    },
    /// A new attempt of the task began (attempt 1 is the first run).
    TaskAttemptStarted { task_id: String, attempt: u32 },
    /// The runner chose the agent that will work on the current attempt.
    TaskAgentAssigned {
        task_id: String,
        attempt: u32,
        agent: AgentKind,
    },
    /// Something the agent did while working on the task (text, tool calls, approvals...).
    TaskActivity { task_id: String, event: AgentEvent },
    TaskAttemptFailed {
        task_id: String,
        attempt: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<AgentKind>,
        error: String,
        will_retry: bool,
    },
    /// The task reached its final state (completed, failed, skipped or cancelled).
    TaskFinished { record: TaskRunRecord },
    PlanFinished {
        plan_id: Uuid,
        succeeded: bool,
        duration_ms: u64,
    },
}

/// Sender for [`SchedulerEvent`]s. Unbounded so a slow interface never stalls the scheduler.
pub type SchedulerObserver = mpsc::UnboundedSender<SchedulerEvent>;

fn notify(observer: &Option<SchedulerObserver>, event: SchedulerEvent) {
    if let Some(tx) = observer {
        let _ = tx.send(event);
    }
}

/// Trait invoked by `DagScheduler` to run one task attempt (implemented by `OrchestraRuntime` or mocks).
pub trait TaskRunner: Send + Sync {
    fn run_attempt(
        &self,
        ctx: TaskAttemptContext,
        cancel: CancellationToken,
    ) -> BoxFuture<'static, Result<TaskAttemptSuccess, TaskAttemptFailure>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResourceMode {
    Read,
    Write,
}

#[derive(Debug, Default)]
struct ResourceLockState {
    readers: HashSet<String>,
    writer: Option<String>,
}

/// Deadlock-free atomic multi-resource RwLock table for `affected_files`.
/// Tasks acquire all required resources in one atomic check before spawning,
/// breaking the Hold-and-Wait condition so deadlocks cannot occur.
#[derive(Debug, Default)]
struct ResourceLockTable {
    resources: HashMap<String, ResourceLockState>,
    held_by_task: HashMap<String, (BTreeSet<String>, ResourceMode)>,
}

impl ResourceLockTable {
    fn can_acquire(
        &self,
        required: &BTreeSet<String>,
        mode: ResourceMode,
        reserved: &HashSet<String>,
    ) -> bool {
        for res in required {
            if reserved.contains(res) {
                return false;
            }
            if let Some(state) = self.resources.get(res) {
                match mode {
                    ResourceMode::Read => {
                        if state.writer.is_some() {
                            return false;
                        }
                    }
                    ResourceMode::Write => {
                        if state.writer.is_some() || !state.readers.is_empty() {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }

    fn acquire(&mut self, task_id: &str, required: &BTreeSet<String>, mode: ResourceMode) {
        if required.is_empty() {
            return;
        }
        for res in required {
            let entry = self.resources.entry(res.clone()).or_default();
            match mode {
                ResourceMode::Read => {
                    entry.readers.insert(task_id.to_string());
                }
                ResourceMode::Write => {
                    entry.writer = Some(task_id.to_string());
                }
            }
        }
        self.held_by_task
            .insert(task_id.to_string(), (required.clone(), mode));
    }

    fn release(&mut self, task_id: &str) {
        let Some((held, mode)) = self.held_by_task.remove(task_id) else {
            return;
        };
        for res in held {
            if let Some(entry) = self.resources.get_mut(&res) {
                match mode {
                    ResourceMode::Read => {
                        entry.readers.remove(task_id);
                    }
                    ResourceMode::Write => {
                        if entry.writer.as_deref() == Some(task_id) {
                            entry.writer = None;
                        }
                    }
                }
                if entry.writer.is_none() && entry.readers.is_empty() {
                    self.resources.remove(&res);
                }
            }
        }
    }
}

fn normalize_resource_path(raw: &str) -> Option<String> {
    let mut normalized = raw.trim().replace('\\', "/");
    while normalized.contains("//") {
        normalized = normalized.replace("//", "/");
    }
    while let Some(stripped) = normalized.strip_prefix("./") {
        normalized = stripped.to_string();
    }
    let trimmed = normalized.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    #[cfg(windows)]
    let canonical = trimmed.to_ascii_lowercase();
    #[cfg(not(windows))]
    let canonical = trimmed.to_string();
    Some(canonical)
}

fn task_resources(task: &PlannedTask) -> BTreeSet<String> {
    task.affected_files
        .iter()
        .filter_map(|p| normalize_resource_path(p))
        .collect()
}

fn task_resource_mode(task: &PlannedTask) -> ResourceMode {
    if task.sandbox == SandboxPolicy::ReadOnly {
        ResourceMode::Read
    } else {
        ResourceMode::Write
    }
}

/// Computes effective task priorities via bottom-up DAG priority inheritance:
/// every prerequisite inherits at least the highest effective priority of any downstream dependent.
fn compute_effective_priorities(
    validated: &ValidatedPlan,
    tasks_by_id: &HashMap<String, PlannedTask>,
    dependents: &HashMap<String, Vec<String>>,
    enabled: bool,
) -> HashMap<String, u32> {
    let mut effective: HashMap<String, u32> = tasks_by_id
        .iter()
        .map(|(id, task)| (id.clone(), task.priority as u32))
        .collect();
    if !enabled {
        return effective;
    }

    for wave in validated.waves.iter().rev() {
        for task_id in wave {
            let mut best = effective.get(task_id).copied().unwrap_or(0);
            if let Some(children) = dependents.get(task_id) {
                for child in children {
                    if let Some(&child_prio) = effective.get(child) {
                        best = best.max(child_prio);
                    }
                }
            }
            effective.insert(task_id.clone(), best);
        }
    }
    effective
}

/// Asynchronous DAG scheduler backed by Tokio.
#[derive(Debug, Clone)]
pub struct DagScheduler {
    config: SchedulerConfig,
    observer: Option<SchedulerObserver>,
}

impl DagScheduler {
    pub fn new(config: SchedulerConfig) -> Self {
        Self {
            config,
            observer: None,
        }
    }

    /// Report live progress to `observer` while plans run.
    pub fn with_observer(mut self, observer: SchedulerObserver) -> Self {
        self.observer = Some(observer);
        self
    }

    pub async fn execute<R>(
        &self,
        validated: &ValidatedPlan,
        runner: Arc<R>,
        cancel: CancellationToken,
    ) -> Result<ScheduleReport, SchedulerError>
    where
        R: TaskRunner + 'static,
    {
        if validated.plan.tasks.is_empty() {
            return Err(SchedulerError::EmptyPlan);
        }

        let started_at = Utc::now();
        let started_instant = Instant::now();
        let plan_id = validated.plan.plan_id;
        let observer = self.observer.clone();
        notify(
            &observer,
            SchedulerEvent::PlanStarted {
                plan_id,
                goal: validated.plan.goal.clone(),
                max_concurrency: self.config.max_concurrency.max(1),
                tasks: validated
                    .plan
                    .tasks
                    .iter()
                    .map(|t| PlannedTaskSummary {
                        task_id: t.id.clone(),
                        title: t.title.clone(),
                        dependencies: t.dependencies.clone(),
                    })
                    .collect(),
            },
        );

        let tasks_by_id: HashMap<String, PlannedTask> = validated
            .plan
            .tasks
            .iter()
            .cloned()
            .map(|t| (t.id.clone(), t))
            .collect();

        let resources_by_id: HashMap<String, (BTreeSet<String>, ResourceMode)> = tasks_by_id
            .iter()
            .map(|(id, task)| (id.clone(), (task_resources(task), task_resource_mode(task))))
            .collect();

        let mut remaining_deps: HashMap<String, HashSet<String>> = HashMap::new();
        let mut dependents: HashMap<String, Vec<String>> = HashMap::new();
        for task in &validated.plan.tasks {
            remaining_deps.insert(
                task.id.clone(),
                task.dependencies.iter().cloned().collect(),
            );
            for dep in &task.dependencies {
                dependents
                    .entry(dep.clone())
                    .or_default()
                    .push(task.id.clone());
            }
        }

        let effective_priorities = compute_effective_priorities(
            validated,
            &tasks_by_id,
            &dependents,
            self.config.enable_priority_inheritance,
        );

        let mut ready: Vec<String> = remaining_deps
            .iter()
            .filter_map(|(id, deps)| deps.is_empty().then_some(id.clone()))
            .collect();
        let mut defer_counts: HashMap<String, u32> = HashMap::new();
        let mut lock_table = ResourceLockTable::default();
        let mut in_flight: HashSet<String> = HashSet::new();
        let mut records: HashMap<String, TaskRunRecord> = HashMap::new();
        let mut outputs: HashMap<String, String> = HashMap::new();
        let mut effective_commits: HashMap<String, Vec<(String, String)>> = HashMap::new();
        let mut exclusive_running = false;

        let semaphore = Arc::new(Semaphore::new(self.config.max_concurrency.max(1)));
        let run_cancel = cancel.child_token();
        let (done_tx, mut done_rx) = mpsc::channel::<TaskRunRecord>(validated.plan.tasks.len().max(8));

        loop {
            // Sort ready tasks deterministically by aged effective priority (desc),
            // raw effective priority (desc), deferral count (desc), then task ID (asc).
            let aging_threshold = self.config.aging_threshold;
            ready.sort_by(|a, b| {
                let eff_a = effective_priorities.get(a).copied().unwrap_or(0);
                let eff_b = effective_priorities.get(b).copied().unwrap_or(0);
                let def_a = defer_counts.get(a).copied().unwrap_or(0);
                let def_b = defer_counts.get(b).copied().unwrap_or(0);
                let score_a = eff_a.saturating_add(def_a.checked_div(aging_threshold).unwrap_or(0));
                let score_b = eff_b.saturating_add(def_b.checked_div(aging_threshold).unwrap_or(0));
                score_b
                    .cmp(&score_a)
                    .then_with(|| def_b.cmp(&def_a))
                    .then_with(|| eff_b.cmp(&eff_a))
                    .then_with(|| a.cmp(b))
            });

            // Dispatch eligible ready tasks respecting concurrency, `can_run_in_parallel`,
            // and atomic multi-resource RwLocks (with reservation fairness to prevent starvation).
            if !run_cancel.is_cancelled() {
                let mut deferred = Vec::new();
                let mut reserved_resources: HashSet<String> = HashSet::new();
                for task_id in ready.drain(..) {
                    let task = &tasks_by_id[&task_id];
                    if exclusive_running || (!task.can_run_in_parallel && !in_flight.is_empty()) {
                        *defer_counts.entry(task_id.clone()).or_insert(0) += 1;
                        deferred.push(task_id);
                        continue;
                    }

                    let (req_resources, mode) = &resources_by_id[&task_id];
                    if self.config.enforce_resource_locks
                        && !lock_table.can_acquire(req_resources, *mode, &reserved_resources)
                    {
                        // Reserve all resources requested by this higher-priority / aged waiting task
                        // so lower-priority tasks later in this wave cannot cut ahead on its files.
                        if *mode == ResourceMode::Write {
                            reserved_resources.extend(req_resources.iter().cloned());
                        }
                        *defer_counts.entry(task_id.clone()).or_insert(0) += 1;
                        deferred.push(task_id);
                        continue;
                    }

                    let Ok(permit) = Arc::clone(&semaphore).try_acquire_owned() else {
                        if self.config.enforce_resource_locks && *mode == ResourceMode::Write {
                            reserved_resources.extend(req_resources.iter().cloned());
                        }
                        *defer_counts.entry(task_id.clone()).or_insert(0) += 1;
                        deferred.push(task_id);
                        continue;
                    };

                    if self.config.enforce_resource_locks {
                        lock_table.acquire(&task_id, req_resources, *mode);
                    }
                    if !task.can_run_in_parallel {
                        exclusive_running = true;
                    }
                    defer_counts.remove(&task_id);
                    in_flight.insert(task_id.clone());

                    let dep_outputs: HashMap<String, String> = task
                        .dependencies
                        .iter()
                        .filter_map(|d| outputs.get(d).map(|o| (d.clone(), o.clone())))
                        .collect();
                    let mut dep_commits: HashMap<String, String> = HashMap::new();
                    for dep in &task.dependencies {
                        if let Some(entries) = effective_commits.get(dep) {
                            for (src_id, sha) in entries {
                                dep_commits.insert(src_id.clone(), sha.clone());
                            }
                        }
                    }

                    let task_clone = task.clone();
                    let runner_clone = Arc::clone(&runner);
                    let tx_clone = done_tx.clone();
                    let attempt_cancel = run_cancel.child_token();
                    let max_retries = task
                        .max_retries
                        .unwrap_or(self.config.default_max_retries);
                    let timeout_secs = task.timeout_secs.or(self.config.default_timeout_secs);
                    let idle_timeout_ms = self.config.default_idle_timeout_ms;
                    let max_backoff_ms = self.config.max_backoff_ms;
                    let task_observer = observer.clone();

                    tokio::spawn(async move {
                        let _permit = permit;
                        let rec = execute_task_with_retries(
                            plan_id,
                            task_clone,
                            dep_outputs,
                            dep_commits,
                            runner_clone,
                            attempt_cancel,
                            max_retries,
                            timeout_secs,
                            idle_timeout_ms,
                            max_backoff_ms,
                            task_observer,
                        )
                        .await;
                        let _ = tx_clone.send(rec).await;
                    });
                }
                ready = deferred;
            }

            // Termination condition: nothing running and either nothing ready or cancelled.
            if in_flight.is_empty() {
                if run_cancel.is_cancelled() {
                    for task in &validated.plan.tasks {
                        if records.contains_key(&task.id) {
                            continue;
                        }
                        let rec = TaskRunRecord {
                            task_id: task.id.clone(),
                            title: task.title.clone(),
                            state: ScheduledTaskState::Cancelled,
                            attempts: 0,
                            assigned_agent: None,
                            reassigned_from: Vec::new(),
                            output: None,
                            worktree: None,
                            result_commit: None,
                            session_id: None,
                            error: Some("cancelled before execution".to_string()),
                            duration_ms: 0,
                        };
                        notify(&observer, SchedulerEvent::TaskFinished { record: rec.clone() });
                        records.insert(task.id.clone(), rec);
                    }
                }
                break;
            }

            // Wait for the next completed task (or external cancellation).
            tokio::select! {
                Some(rec) = done_rx.recv() => {
                    notify(&observer, SchedulerEvent::TaskFinished { record: rec.clone() });
                    let task_id = rec.task_id.clone();
                    in_flight.remove(&task_id);
                    lock_table.release(&task_id);
                    if !tasks_by_id[&task_id].can_run_in_parallel {
                        exclusive_running = false;
                    }

                    match rec.state {
                        ScheduledTaskState::Completed => {
                            if let Some(out) = &rec.output {
                                outputs.insert(task_id.clone(), out.clone());
                            }
                            if let Some(sha) = &rec.result_commit {
                                effective_commits
                                    .insert(task_id.clone(), vec![(task_id.clone(), sha.clone())]);
                            } else {
                                // Carry forward upstream snapshot commits across read-only / no-op tasks
                                // so transitive dependents still inherit earlier file edits.
                                let mut inherited = Vec::new();
                                for dep in &tasks_by_id[&task_id].dependencies {
                                    if let Some(entries) = effective_commits.get(dep) {
                                        for entry in entries {
                                            if !inherited.contains(entry) {
                                                inherited.push(entry.clone());
                                            }
                                        }
                                    }
                                }
                                if !inherited.is_empty() {
                                    effective_commits.insert(task_id.clone(), inherited);
                                }
                            }
                            if let Some(children) = dependents.get(&task_id) {
                                for child in children {
                                    if let Some(deps) = remaining_deps.get_mut(child) {
                                        deps.remove(&task_id);
                                        if deps.is_empty()
                                            && !records.contains_key(child)
                                            && !in_flight.contains(child)
                                        {
                                            ready.push(child.clone());
                                        }
                                    }
                                }
                            }
                        }
                        ScheduledTaskState::Failed => {
                            match self.config.failure_policy {
                                FailurePolicy::FailFast => {
                                    run_cancel.cancel();
                                }
                                FailurePolicy::ContinueIndependent => {
                                    mark_downstream_skipped(
                                        &task_id,
                                        &dependents,
                                        &tasks_by_id,
                                        &mut records,
                                        &observer,
                                    );
                                }
                            }
                        }
                        ScheduledTaskState::Cancelled | ScheduledTaskState::Skipped => {
                            mark_downstream_skipped(
                                &task_id,
                                &dependents,
                                &tasks_by_id,
                                &mut records,
                                &observer,
                            );
                        }
                    }

                    records.insert(task_id, rec);
                }
            }
        }

        // Preserve original task order in the final report.
        let ordered_records: Vec<TaskRunRecord> = validated
            .plan
            .tasks
            .iter()
            .filter_map(|t| records.remove(&t.id))
            .collect();

        let succeeded = ordered_records
            .iter()
            .all(|r| r.state == ScheduledTaskState::Completed);
        let finished_at = Utc::now();
        notify(
            &observer,
            SchedulerEvent::PlanFinished {
                plan_id,
                succeeded,
                duration_ms: started_instant.elapsed().as_millis() as u64,
            },
        );

        Ok(ScheduleReport {
            plan_id,
            goal: validated.plan.goal.clone(),
            started_at,
            finished_at,
            duration_ms: started_instant.elapsed().as_millis() as u64,
            succeeded,
            tasks: ordered_records,
        })
    }
}

#[allow(clippy::too_many_arguments)]
async fn execute_task_with_retries<R: TaskRunner + 'static>(
    plan_id: Uuid,
    task: PlannedTask,
    dependency_outputs: HashMap<String, String>,
    dependency_commits: HashMap<String, String>,
    runner: Arc<R>,
    cancel: CancellationToken,
    max_retries: u32,
    timeout_secs: Option<u64>,
    idle_timeout_ms: Option<u64>,
    max_backoff_ms: Option<u64>,
    observer: Option<SchedulerObserver>,
) -> TaskRunRecord {
    let total_started = Instant::now();
    let mut excluded_agents: Vec<AgentKind> = Vec::new();
    let mut last_error = String::new();
    let mut attempts = 0u32;

    for attempt in 1..=(max_retries + 1) {
        if cancel.is_cancelled() {
            return TaskRunRecord {
                task_id: task.id,
                title: task.title,
                state: ScheduledTaskState::Cancelled,
                attempts,
                assigned_agent: None,
                reassigned_from: excluded_agents,
                output: None,
                worktree: None,
                result_commit: None,
                session_id: None,
                error: Some("cancelled".to_string()),
                duration_ms: total_started.elapsed().as_millis() as u64,
            };
        }

        attempts = attempt;
        notify(
            &observer,
            SchedulerEvent::TaskAttemptStarted {
                task_id: task.id.clone(),
                attempt,
            },
        );
        let heartbeat = TaskHeartbeat::new();
        let ctx = TaskAttemptContext {
            plan_id,
            task: task.clone(),
            attempt,
            excluded_agents: excluded_agents.clone(),
            dependency_outputs: dependency_outputs.clone(),
            dependency_commits: dependency_commits.clone(),
            heartbeat: heartbeat.clone(),
        };

        let attempt_cancel = cancel.child_token();
        let fut = runner.run_attempt(ctx, attempt_cancel.clone());

        let result = run_attempt_with_watchdogs(
            fut,
            heartbeat,
            attempt_cancel,
            timeout_secs.map(Duration::from_secs),
            idle_timeout_ms.filter(|&ms| ms > 0).map(Duration::from_millis),
        )
        .await;

        match result {
            Ok(success) => {
                return TaskRunRecord {
                    task_id: task.id,
                    title: task.title,
                    state: ScheduledTaskState::Completed,
                    attempts,
                    assigned_agent: Some(success.agent),
                    reassigned_from: excluded_agents,
                    output: Some(success.output),
                    worktree: success.worktree,
                    result_commit: success.result_commit,
                    session_id: success.session_id,
                    error: None,
                    duration_ms: total_started.elapsed().as_millis() as u64,
                };
            }
            Err(failure) => {
                last_error = failure.message.clone();
                let will_retry =
                    failure.retryable && attempt <= max_retries && !cancel.is_cancelled();
                notify(
                    &observer,
                    SchedulerEvent::TaskAttemptFailed {
                        task_id: task.id.clone(),
                        attempt,
                        agent: failure.agent.clone(),
                        error: failure.message.clone(),
                        will_retry,
                    },
                );
                if let Some(failed_agent) = failure.agent
                    && !excluded_agents.contains(&failed_agent)
                {
                    excluded_agents.push(failed_agent);
                }

                if cancel.is_cancelled() {
                    return TaskRunRecord {
                        task_id: task.id,
                        title: task.title,
                        state: ScheduledTaskState::Cancelled,
                        attempts,
                        assigned_agent: None,
                        reassigned_from: excluded_agents,
                        output: None,
                        worktree: None,
                        result_commit: None,
                        session_id: None,
                        error: Some("cancelled".to_string()),
                        duration_ms: total_started.elapsed().as_millis() as u64,
                    };
                }

                if !failure.retryable || attempt > max_retries {
                    break;
                }

                let mut delay = backoff(u64::from(attempt));
                if let Some(cap) = max_backoff_ms {
                    delay = delay.min(Duration::from_millis(cap));
                }
                tokio::select! {
                    _ = cancel.cancelled() => {},
                    _ = tokio::time::sleep(delay) => {},
                }
            }
        }
    }

    TaskRunRecord {
        task_id: task.id,
        title: task.title,
        state: ScheduledTaskState::Failed,
        attempts,
        assigned_agent: None,
        reassigned_from: excluded_agents,
        output: None,
        worktree: None,
        result_commit: None,
        session_id: None,
        error: Some(last_error),
        duration_ms: total_started.elapsed().as_millis() as u64,
    }
}

async fn run_attempt_with_watchdogs(
    fut: BoxFuture<'static, Result<TaskAttemptSuccess, TaskAttemptFailure>>,
    heartbeat: TaskHeartbeat,
    attempt_cancel: CancellationToken,
    hard_timeout: Option<Duration>,
    idle_timeout: Option<Duration>,
) -> Result<TaskAttemptSuccess, TaskAttemptFailure> {
    tokio::pin!(fut);

    let hard_sleep = async {
        match hard_timeout {
            Some(dur) => tokio::time::sleep(dur).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(hard_sleep);

    let idle_watchdog = async {
        match idle_timeout {
            Some(dur) => heartbeat.wait_for_stall(dur).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(idle_watchdog);

    tokio::select! {
        res = &mut fut => res,
        _ = &mut hard_sleep => {
            attempt_cancel.cancel();
            let secs = hard_timeout.map(|d| d.as_secs()).unwrap_or(0);
            Err(TaskAttemptFailure {
                agent: None,
                message: format!("task timed out after {secs}s"),
                retryable: true,
                rate_limited: false,
            })
        }
        _ = &mut idle_watchdog => {
            attempt_cancel.cancel();
            let ms = idle_timeout.map(|d| d.as_millis()).unwrap_or(0);
            Err(TaskAttemptFailure {
                agent: None,
                message: format!("task watchdog triggered: no progress for {ms}ms"),
                retryable: true,
                rate_limited: false,
            })
        }
    }
}

fn mark_downstream_skipped(
    failed_id: &str,
    dependents: &HashMap<String, Vec<String>>,
    tasks_by_id: &HashMap<String, PlannedTask>,
    records: &mut HashMap<String, TaskRunRecord>,
    observer: &Option<SchedulerObserver>,
) {
    let mut stack = vec![failed_id.to_string()];
    while let Some(current) = stack.pop() {
        if let Some(children) = dependents.get(&current) {
            for child in children {
                if !records.contains_key(child) {
                    let task = &tasks_by_id[child];
                    let record = TaskRunRecord {
                        task_id: child.clone(),
                        title: task.title.clone(),
                        state: ScheduledTaskState::Skipped,
                        attempts: 0,
                        assigned_agent: None,
                        reassigned_from: Vec::new(),
                        output: None,
                        worktree: None,
                        result_commit: None,
                        session_id: None,
                        error: Some(format!("skipped because upstream task '{failed_id}' failed")),
                        duration_ms: 0,
                    };
                    notify(
                        observer,
                        SchedulerEvent::TaskFinished {
                            record: record.clone(),
                        },
                    );
                    records.insert(child.clone(), record);
                    stack.push(child.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orchestra_planner::{TaskPlan, TaskPriority, validate_plan};
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;

    struct MockRunner {
        fail_first_on: HashSet<String>,
        always_fail: HashSet<String>,
        max_concurrent_observed: AtomicUsize,
        current_concurrent: AtomicUsize,
    }

    impl TaskRunner for MockRunner {
        fn run_attempt(
            &self,
            ctx: TaskAttemptContext,
            _cancel: CancellationToken,
        ) -> BoxFuture<'static, Result<TaskAttemptSuccess, TaskAttemptFailure>> {
            let cur = self.current_concurrent.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_concurrent_observed
                .fetch_max(cur, Ordering::SeqCst);

            let should_fail_first =
                ctx.attempt == 1 && self.fail_first_on.contains(&ctx.task.id);
            let should_always_fail = self.always_fail.contains(&ctx.task.id);
            self.current_concurrent.fetch_sub(1, Ordering::SeqCst);

            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(15)).await;
                if should_always_fail {
                    return Err(TaskAttemptFailure {
                        agent: Some(AgentKind::Codex),
                        message: "permanent failure".to_string(),
                        retryable: false,
                        rate_limited: false,
                    });
                }
                if should_fail_first {
                    return Err(TaskAttemptFailure {
                        agent: Some(AgentKind::Codex),
                        message: "rate limited".to_string(),
                        retryable: true,
                        rate_limited: true,
                    });
                }

                // Verify reassignment: if Codex was excluded, switch to Claude!
                let agent = if ctx.excluded_agents.contains(&AgentKind::Codex) {
                    AgentKind::Claude
                } else {
                    AgentKind::Codex
                };
                Ok(TaskAttemptSuccess {
                    agent,
                    output: format!("done:{}", ctx.task.id),
                    duration_ms: 15,
                    worktree: None,
                    result_commit: None,
                    session_id: None,
                })
            })
        }
    }

    #[tokio::test]
    async fn schedules_dag_with_reassignment_and_continue_independent_recovery() {
        let t1 = PlannedTask::new("t1", "Build base", "base");
        let mut t2 = PlannedTask::new("t2", "Flaky task", "reassigned to claude");
        t2.dependencies = vec!["t1".to_string()];
        t2.priority = TaskPriority::High;

        let mut t3 = PlannedTask::new("t3", "Failing branch", "fails");
        t3.dependencies = vec!["t1".to_string()];

        let mut t4 = PlannedTask::new("t4", "Depends on t3", "should be skipped");
        t4.dependencies = vec!["t3".to_string()];

        let validated = validate_plan(TaskPlan {
            plan_id: Uuid::new_v4(),
            goal: "DAG test".to_string(),
            requirements: vec![],
            constraints: vec![],
            tasks: vec![t1, t2, t3, t4],
            created_at: Utc::now(),
        })
        .unwrap();

        let runner = Arc::new(MockRunner {
            fail_first_on: ["t2".to_string()].into_iter().collect(),
            always_fail: ["t3".to_string()].into_iter().collect(),
            max_concurrent_observed: AtomicUsize::new(0),
            current_concurrent: AtomicUsize::new(0),
        });

        let scheduler = DagScheduler::new(SchedulerConfig {
            max_concurrency: 2,
            default_max_retries: 2,
            default_timeout_secs: Some(5),
            failure_policy: FailurePolicy::ContinueIndependent,
            max_backoff_ms: Some(10),
            ..SchedulerConfig::default()
        });

        let report = scheduler
            .execute(&validated, runner, CancellationToken::new())
            .await
            .unwrap();

        assert!(!report.succeeded);
        let by_id: HashMap<&str, &TaskRunRecord> = report
            .tasks
            .iter()
            .map(|r| (r.task_id.as_str(), r))
            .collect();

        assert_eq!(by_id["t1"].state, ScheduledTaskState::Completed);
        assert_eq!(by_id["t2"].state, ScheduledTaskState::Completed);
        assert_eq!(by_id["t2"].attempts, 2);
        assert_eq!(by_id["t2"].assigned_agent, Some(AgentKind::Claude));
        assert_eq!(by_id["t2"].reassigned_from, vec![AgentKind::Codex]);
        assert_eq!(by_id["t3"].state, ScheduledTaskState::Failed);
        assert_eq!(by_id["t4"].state, ScheduledTaskState::Skipped);
    }

    struct ResourceTrackingRunner {
        active_by_file: Arc<Mutex<HashMap<String, usize>>>,
        max_writers_on_shared: Arc<AtomicUsize>,
        max_readers_on_shared: Arc<AtomicUsize>,
        max_total_concurrent: Arc<AtomicUsize>,
        total_active: Arc<AtomicUsize>,
    }

    impl TaskRunner for ResourceTrackingRunner {
        fn run_attempt(
            &self,
            ctx: TaskAttemptContext,
            _cancel: CancellationToken,
        ) -> BoxFuture<'static, Result<TaskAttemptSuccess, TaskAttemptFailure>> {
            let active_by_file = Arc::clone(&self.active_by_file);
            let max_writers = Arc::clone(&self.max_writers_on_shared);
            let max_readers = Arc::clone(&self.max_readers_on_shared);
            let max_total = Arc::clone(&self.max_total_concurrent);
            let total_active = Arc::clone(&self.total_active);
            let is_reader = ctx.task.sandbox == SandboxPolicy::ReadOnly;
            let files: Vec<String> = ctx
                .task
                .affected_files
                .iter()
                .filter_map(|p| normalize_resource_path(p))
                .collect();

            Box::pin(async move {
                let total = total_active.fetch_add(1, Ordering::SeqCst) + 1;
                max_total.fetch_max(total, Ordering::SeqCst);

                {
                    let mut guard = active_by_file.lock().unwrap();
                    for f in &files {
                        let c = guard.entry(f.clone()).or_insert(0);
                        *c += 1;
                        if f == "src/shared.rs" {
                            if is_reader {
                                max_readers.fetch_max(*c, Ordering::SeqCst);
                            } else {
                                max_writers.fetch_max(*c, Ordering::SeqCst);
                            }
                        }
                    }
                }

                tokio::time::sleep(Duration::from_millis(45)).await;

                {
                    let mut guard = active_by_file.lock().unwrap();
                    for f in &files {
                        if let Some(c) = guard.get_mut(f) {
                            *c = c.saturating_sub(1);
                        }
                    }
                }
                total_active.fetch_sub(1, Ordering::SeqCst);

                Ok(TaskAttemptSuccess {
                    agent: AgentKind::Codex,
                    output: format!("ok:{}", ctx.task.id),
                    duration_ms: 45,
                    worktree: None,
                    result_commit: None,
                    session_id: None,
                })
            })
        }
    }

    #[tokio::test]
    async fn rtos_resource_locks_serialize_conflicting_writers_and_allow_parallel_readers_and_disjoint_files()
    {
        // Two writers targeting the exact same file (with different path syntax ./ vs \)
        let mut w1 = PlannedTask::new("w1", "Write shared 1", "edit");
        w1.affected_files = vec!["./src/shared.rs".to_string()];
        w1.sandbox = SandboxPolicy::WorkspaceWrite;

        let mut w2 = PlannedTask::new("w2", "Write shared 2", "edit");
        w2.affected_files = vec!["src\\shared.rs".to_string()];
        w2.sandbox = SandboxPolicy::WorkspaceWrite;

        // Disjoint writer must still run in parallel with w1
        let mut w_other = PlannedTask::new("w_other", "Write other", "edit");
        w_other.affected_files = vec!["src/other.rs".to_string()];
        w_other.sandbox = SandboxPolicy::WorkspaceWrite;

        // Two read-only readers on src/shared.rs depend on w1+w2 so they run together afterwards
        let mut r1 = PlannedTask::new("r1", "Read shared 1", "inspect");
        r1.dependencies = vec!["w1".to_string(), "w2".to_string()];
        r1.affected_files = vec!["src/shared.rs".to_string()];
        r1.sandbox = SandboxPolicy::ReadOnly;

        let mut r2 = PlannedTask::new("r2", "Read shared 2", "inspect");
        r2.dependencies = vec!["w1".to_string(), "w2".to_string()];
        r2.affected_files = vec!["src/shared.rs".to_string()];
        r2.sandbox = SandboxPolicy::ReadOnly;

        let validated = validate_plan(TaskPlan {
            plan_id: Uuid::new_v4(),
            goal: "Resource locks".to_string(),
            requirements: vec![],
            constraints: vec![],
            tasks: vec![w1, w2, w_other, r1, r2],
            created_at: Utc::now(),
        })
        .unwrap();

        let runner = Arc::new(ResourceTrackingRunner {
            active_by_file: Arc::new(Mutex::new(HashMap::new())),
            max_writers_on_shared: Arc::new(AtomicUsize::new(0)),
            max_readers_on_shared: Arc::new(AtomicUsize::new(0)),
            max_total_concurrent: Arc::new(AtomicUsize::new(0)),
            total_active: Arc::new(AtomicUsize::new(0)),
        });

        let scheduler = DagScheduler::new(SchedulerConfig {
            max_concurrency: 4,
            default_max_retries: 0,
            enforce_resource_locks: true,
            ..SchedulerConfig::default()
        });

        let report = scheduler
            .execute(&validated, Arc::clone(&runner), CancellationToken::new())
            .await
            .unwrap();

        assert!(report.succeeded);
        assert_eq!(
            runner.max_writers_on_shared.load(Ordering::SeqCst),
            1,
            "overlapping writers must never run concurrently on the same file"
        );
        assert_eq!(
            runner.max_readers_on_shared.load(Ordering::SeqCst),
            2,
            "read-only tasks must be allowed to share the same file concurrently"
        );
        assert!(
            runner.max_total_concurrent.load(Ordering::SeqCst) >= 2,
            "disjoint files must still run in parallel"
        );
    }

    struct OrderRecordingRunner {
        order: Arc<Mutex<Vec<String>>>,
    }

    impl TaskRunner for OrderRecordingRunner {
        fn run_attempt(
            &self,
            ctx: TaskAttemptContext,
            _cancel: CancellationToken,
        ) -> BoxFuture<'static, Result<TaskAttemptSuccess, TaskAttemptFailure>> {
            let order = Arc::clone(&self.order);
            Box::pin(async move {
                order.lock().unwrap().push(ctx.task.id.clone());
                tokio::time::sleep(Duration::from_millis(5)).await;
                Ok(TaskAttemptSuccess {
                    agent: AgentKind::Codex,
                    output: ctx.task.id,
                    duration_ms: 5,
                    worktree: None,
                    result_commit: None,
                    session_id: None,
                })
            })
        }
    }

    #[tokio::test]
    async fn priority_inheritance_promotes_prerequisite_of_critical_task() {
        // `a_prereq` is marked Low, but blocks `z_critical` (Critical).
        // `m_unrelated` is High. With max_concurrency=1 and priority inheritance,
        // `a_prereq` must inherit Critical and execute BEFORE `m_unrelated`.
        let mut prereq = PlannedTask::new("a_prereq", "Low prereq", "prep");
        prereq.priority = TaskPriority::Low;

        let mut crit = PlannedTask::new("z_critical", "Critical task", "finish");
        crit.dependencies = vec!["a_prereq".to_string()];
        crit.priority = TaskPriority::Critical;

        let mut high = PlannedTask::new("m_unrelated", "High unrelated", "other");
        high.priority = TaskPriority::High;

        let validated = validate_plan(TaskPlan {
            plan_id: Uuid::new_v4(),
            goal: "Priority inheritance".to_string(),
            requirements: vec![],
            constraints: vec![],
            tasks: vec![prereq, crit, high],
            created_at: Utc::now(),
        })
        .unwrap();

        let order = Arc::new(Mutex::new(Vec::new()));
        let runner = Arc::new(OrderRecordingRunner {
            order: Arc::clone(&order),
        });
        let scheduler = DagScheduler::new(SchedulerConfig {
            max_concurrency: 1,
            default_max_retries: 0,
            enable_priority_inheritance: true,
            ..SchedulerConfig::default()
        });

        let report = scheduler
            .execute(&validated, runner, CancellationToken::new())
            .await
            .unwrap();

        assert!(report.succeeded);
        let ran = order.lock().unwrap().clone();
        assert_eq!(
            ran,
            vec!["a_prereq", "z_critical", "m_unrelated"],
            "prerequisite of a critical task must run before unrelated High task"
        );
    }

    #[tokio::test]
    async fn aging_prevents_starvation_of_low_priority_task() {
        // A chain of newly arriving Normal tasks (n1 -> n2 -> n3 -> n4) alongside a Low task
        // waiting since t=0, with max_concurrency=1 and aging_threshold=2.
        // Without aging, each newly unlocked Normal task would preempt `z_low`, forcing it dead last.
        // With aging_threshold=2, after two deferrals `z_low` reaches score 0 + 2/2 = 1 and wins
        // over the freshly arrived `n3` (score 1, defer_count 0), running at index 2!
        let n1 = PlannedTask::new("n1", "n1", "n1");
        let mut n2 = PlannedTask::new("n2", "n2", "n2");
        n2.dependencies = vec!["n1".to_string()];
        let mut n3 = PlannedTask::new("n3", "n3", "n3");
        n3.dependencies = vec!["n2".to_string()];
        let mut n4 = PlannedTask::new("n4", "n4", "n4");
        n4.dependencies = vec!["n3".to_string()];
        let mut low = PlannedTask::new("z_low", "Low waiting task", "low");
        low.priority = TaskPriority::Low;

        let validated = validate_plan(TaskPlan {
            plan_id: Uuid::new_v4(),
            goal: "Aging anti-starvation".to_string(),
            requirements: vec![],
            constraints: vec![],
            tasks: vec![n1, n2, n3, n4, low],
            created_at: Utc::now(),
        })
        .unwrap();

        let order = Arc::new(Mutex::new(Vec::new()));
        let runner = Arc::new(OrderRecordingRunner {
            order: Arc::clone(&order),
        });
        let scheduler = DagScheduler::new(SchedulerConfig {
            max_concurrency: 1,
            default_max_retries: 0,
            aging_threshold: 2,
            ..SchedulerConfig::default()
        });

        let report = scheduler
            .execute(&validated, runner, CancellationToken::new())
            .await
            .unwrap();

        assert!(report.succeeded);
        let ran = order.lock().unwrap().clone();
        let low_pos = ran.iter().position(|id| id == "z_low").unwrap();
        assert!(
            low_pos < 4,
            "aged low-priority task must advance before running dead last: {ran:?}"
        );
    }

    struct WatchdogTestRunner {
        stalled_was_cancelled: Arc<std::sync::atomic::AtomicBool>,
    }

    impl TaskRunner for WatchdogTestRunner {
        fn run_attempt(
            &self,
            ctx: TaskAttemptContext,
            cancel: CancellationToken,
        ) -> BoxFuture<'static, Result<TaskAttemptSuccess, TaskAttemptFailure>> {
            let stalled_was_cancelled = Arc::clone(&self.stalled_was_cancelled);
            Box::pin(async move {
                if ctx.attempt == 1 {
                    // Attempt 1 hangs silently without kicking the heartbeat.
                    cancel.cancelled().await;
                    stalled_was_cancelled.store(true, Ordering::SeqCst);
                    return Err(TaskAttemptFailure {
                        agent: Some(AgentKind::Codex),
                        message: "cancelled after stall".to_string(),
                        retryable: true,
                        rate_limited: false,
                    });
                }

                // Attempt 2 runs longer than idle_timeout (70ms) total (~130ms),
                // but kicks the heartbeat every 25ms so the watchdog keeps it alive!
                for _ in 0..5 {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    ctx.heartbeat.kick();
                }
                Ok(TaskAttemptSuccess {
                    agent: AgentKind::Claude,
                    output: "completed with heartbeats".to_string(),
                    duration_ms: 125,
                    worktree: None,
                    result_commit: None,
                    session_id: None,
                })
            })
        }
    }

    #[tokio::test]
    async fn idle_watchdog_aborts_stalled_attempt_and_preserves_active_heartbeat_attempt() {
        let task = PlannedTask::new("t1", "Watchdog task", "run");
        let validated = validate_plan(TaskPlan {
            plan_id: Uuid::new_v4(),
            goal: "Watchdog test".to_string(),
            requirements: vec![],
            constraints: vec![],
            tasks: vec![task],
            created_at: Utc::now(),
        })
        .unwrap();

        let stalled_cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let runner = Arc::new(WatchdogTestRunner {
            stalled_was_cancelled: Arc::clone(&stalled_cancelled),
        });

        let scheduler = DagScheduler::new(SchedulerConfig {
            max_concurrency: 1,
            default_max_retries: 1,
            default_timeout_secs: Some(5),
            default_idle_timeout_ms: Some(70),
            max_backoff_ms: Some(10),
            ..SchedulerConfig::default()
        });

        let started = Instant::now();
        let report = scheduler
            .execute(&validated, runner, CancellationToken::new())
            .await
            .unwrap();

        assert!(report.succeeded, "{report:?}");
        assert_eq!(report.tasks[0].attempts, 2);
        assert_eq!(report.tasks[0].assigned_agent, Some(AgentKind::Claude));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "watchdog must fail stalled attempt long before the 5s hard timeout"
        );
    }
}
