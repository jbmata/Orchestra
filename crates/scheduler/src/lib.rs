//! Tokio-based DAG task scheduler supporting concurrency limits, priorities, retries,
//! timeouts, cancellation, failure recovery, and cross-agent reassignment.

use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use orchestra_events::{AgentEvent, AgentKind};
use orchestra_executor::backoff;
use orchestra_planner::{PlannedTask, ValidatedPlan};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::{Semaphore, mpsc};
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

/// Configuration for a `DagScheduler` run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchedulerConfig {
    pub max_concurrency: usize,
    pub default_max_retries: u32,
    pub default_timeout_secs: Option<u64>,
    pub failure_policy: FailurePolicy,
    /// Optional cap on retry backoff delay (useful in fast tests).
    pub max_backoff_ms: Option<u64>,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            max_concurrency: 3,
            default_max_retries: 1,
            default_timeout_secs: None,
            failure_policy: FailurePolicy::ContinueIndependent,
            max_backoff_ms: Some(5_000),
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

        let mut ready: Vec<String> = remaining_deps
            .iter()
            .filter_map(|(id, deps)| deps.is_empty().then_some(id.clone()))
            .collect();
        let mut in_flight: HashSet<String> = HashSet::new();
        let mut records: HashMap<String, TaskRunRecord> = HashMap::new();
        let mut outputs: HashMap<String, String> = HashMap::new();
        let mut exclusive_running = false;

        let semaphore = Arc::new(Semaphore::new(self.config.max_concurrency.max(1)));
        let run_cancel = cancel.child_token();
        let (done_tx, mut done_rx) = mpsc::channel::<TaskRunRecord>(validated.plan.tasks.len().max(8));

        loop {
            // Sort ready tasks deterministically by priority (desc), then task ID (asc).
            ready.sort_by(|a, b| {
                tasks_by_id[b]
                    .priority
                    .cmp(&tasks_by_id[a].priority)
                    .then_with(|| a.cmp(b))
            });

            // Dispatch eligible ready tasks respecting concurrency and `can_run_in_parallel`.
            if !run_cancel.is_cancelled() {
                let mut deferred = Vec::new();
                for task_id in ready.drain(..) {
                    let task = &tasks_by_id[&task_id];
                    if exclusive_running || (!task.can_run_in_parallel && !in_flight.is_empty()) {
                        deferred.push(task_id);
                        continue;
                    }
                    let Ok(permit) = Arc::clone(&semaphore).try_acquire_owned() else {
                        deferred.push(task_id);
                        continue;
                    };

                    if !task.can_run_in_parallel {
                        exclusive_running = true;
                    }
                    in_flight.insert(task_id.clone());

                    let dep_outputs: HashMap<String, String> = task
                        .dependencies
                        .iter()
                        .filter_map(|d| outputs.get(d).map(|o| (d.clone(), o.clone())))
                        .collect();

                    let task_clone = task.clone();
                    let runner_clone = Arc::clone(&runner);
                    let tx_clone = done_tx.clone();
                    let attempt_cancel = run_cancel.child_token();
                    let max_retries = task
                        .max_retries
                        .unwrap_or(self.config.default_max_retries);
                    let timeout_secs = task.timeout_secs.or(self.config.default_timeout_secs);
                    let max_backoff_ms = self.config.max_backoff_ms;
                    let task_observer = observer.clone();

                    tokio::spawn(async move {
                        let _permit = permit;
                        let rec = execute_task_with_retries(
                            plan_id,
                            task_clone,
                            dep_outputs,
                            runner_clone,
                            attempt_cancel,
                            max_retries,
                            timeout_secs,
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
                    if !tasks_by_id[&task_id].can_run_in_parallel {
                        exclusive_running = false;
                    }

                    match rec.state {
                        ScheduledTaskState::Completed => {
                            if let Some(out) = &rec.output {
                                outputs.insert(task_id.clone(), out.clone());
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
    runner: Arc<R>,
    cancel: CancellationToken,
    max_retries: u32,
    timeout_secs: Option<u64>,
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
        let ctx = TaskAttemptContext {
            plan_id,
            task: task.clone(),
            attempt,
            excluded_agents: excluded_agents.clone(),
            dependency_outputs: dependency_outputs.clone(),
        };

        let attempt_cancel = cancel.child_token();
        let fut = runner.run_attempt(ctx, attempt_cancel.clone());

        let result = match timeout_secs {
            Some(secs) => match tokio::time::timeout(Duration::from_secs(secs), fut).await {
                Ok(res) => res,
                Err(_) => {
                    attempt_cancel.cancel();
                    Err(TaskAttemptFailure {
                        agent: None,
                        message: format!("task timed out after {secs}s"),
                        retryable: true,
                        rate_limited: false,
                    })
                }
            },
            None => fut.await,
        };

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
        session_id: None,
        error: Some(last_error),
        duration_ms: total_started.elapsed().as_millis() as u64,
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
    use std::sync::atomic::{AtomicUsize, Ordering};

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
            let current_ref = unsafe_noop_counter();
            let _ = current_ref;

            // Decrement on completion inside async block via raw Arc not needed here since
            // we capture the pointer cleanly via a small channel-free approach:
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
                    session_id: None,
                })
            })
        }
    }

    fn unsafe_noop_counter() -> usize {
        0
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
}
