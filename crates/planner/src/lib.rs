//! Structured task planner with provider-agnostic delegation and runtime DAG validation.

use chrono::{DateTime, Utc};
use orchestra_agent_api::{SandboxPolicy, TaskKind};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use thiserror::Error;
use uuid::Uuid;

/// Priority level used by the DAG scheduler when ordering ready tasks.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TaskPriority {
    Low = 0,
    #[default]
    Normal = 1,
    High = 2,
    Critical = 3,
}

/// One atomic executable unit within a validated `TaskPlan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedTask {
    pub id: String,
    pub title: String,
    pub description: String,
    #[serde(default)]
    pub task_kind: TaskKind,
    #[serde(default)]
    pub dependencies: Vec<String>,
    #[serde(default)]
    pub affected_files: Vec<String>,
    #[serde(default)]
    pub required_tools: Vec<String>,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
    #[serde(default = "default_true")]
    pub can_run_in_parallel: bool,
    #[serde(default)]
    pub priority: TaskPriority,
    #[serde(default)]
    pub sandbox: SandboxPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<u32>,
}

fn default_true() -> bool {
    true
}

impl PlannedTask {
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            description: description.into(),
            task_kind: TaskKind::General,
            dependencies: Vec::new(),
            affected_files: Vec::new(),
            required_tools: Vec::new(),
            acceptance_criteria: Vec::new(),
            can_run_in_parallel: true,
            priority: TaskPriority::Normal,
            sandbox: SandboxPolicy::WorkspaceWrite,
            timeout_secs: None,
            max_retries: None,
        }
    }
}

/// Complete structured execution plan validated by the runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskPlan {
    #[serde(default = "Uuid::new_v4")]
    pub plan_id: Uuid,
    pub goal: String,
    #[serde(default)]
    pub requirements: Vec<String>,
    #[serde(default)]
    pub constraints: Vec<String>,
    pub tasks: Vec<PlannedTask>,
    #[serde(default = "Utc::now")]
    pub created_at: DateTime<Utc>,
}

/// Non-fatal structural warnings detected during runtime plan validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanWarning {
    pub code: String,
    pub message: String,
}

/// Validated plan along with computed topological waves and structural warnings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidatedPlan {
    pub plan: TaskPlan,
    /// Execution waves where tasks within the same wave have all dependencies satisfied.
    pub waves: Vec<Vec<String>>,
    pub warnings: Vec<PlanWarning>,
}

#[derive(Debug, Error)]
pub enum PlannerError {
    #[error("plan goal cannot be empty")]
    EmptyGoal,

    #[error("plan must contain at least one task")]
    EmptyTasks,

    #[error("task id cannot be empty")]
    EmptyTaskId,

    #[error("duplicate task id '{0}'")]
    DuplicateTaskId(String),

    #[error("task '{task_id}' depends on itself")]
    SelfDependency { task_id: String },

    #[error("task '{task_id}' references unknown dependency '{dependency}'")]
    UnknownDependency { task_id: String, dependency: String },

    #[error("cyclic dependency detected involving tasks: {0}")]
    CyclicDependencies(String),

    #[error("failed to extract JSON plan from agent output: {0}")]
    JsonExtract(String),

    #[error("failed to parse plan JSON: {0}")]
    JsonParse(#[from] serde_json::Error),
}

/// Build a strict provider-agnostic prompt so ANY agent can generate a structured `TaskPlan`.
pub fn build_planning_prompt(
    user_request: &str,
    workspace_context: Option<&str>,
    memory_summary: Option<&str>,
) -> String {
    let mut prompt = String::from(
        "You are acting as the Task Planner for Orchestra (a local multi-agent orchestrator).\n\
         Decompose the user's request into a valid JSON execution plan (DAG).\n\
         Output ONLY a single JSON object matching this exact schema (no prose outside the JSON):\n\
         {\n\
           \"goal\": \"concise overall objective\",\n\
           \"requirements\": [\"explicit requirement 1\"],\n\
           \"constraints\": [\"constraint 1\"],\n\
           \"tasks\": [\n\
             {\n\
               \"id\": \"t1\",\n\
               \"title\": \"short imperative title\",\n\
               \"description\": \"detailed actionable instructions\",\n\
               \"task_kind\": \"coding|debugging|refactoring|code-review|architecture|documentation|research|testing|general\",\n\
               \"dependencies\": [],\n\
               \"affected_files\": [\"relative/path.rs\"],\n\
               \"required_tools\": [\"cargo\"],\n\
               \"acceptance_criteria\": [\"verifiable objective criterion\"],\n\
               \"can_run_in_parallel\": true,\n\
               \"priority\": \"low|normal|high|critical\",\n\
               \"sandbox\": \"read-only|workspace-write|full-access|provider-default\"\n\
             }\n\
           ]\n\
         }\n\
         Rules:\n\
         - Every dependency id must reference an earlier or distinct task id with NO cycles.\n\
         - Tasks modifying the same files must either declare a dependency or set can_run_in_parallel=false.\n",
    );

    if let Some(mem) = memory_summary
        && !mem.trim().is_empty()
    {
        prompt.push_str("\nHistorical memory context:\n");
        prompt.push_str(mem.trim());
        prompt.push('\n');
    }

    if let Some(ctx) = workspace_context
        && !ctx.trim().is_empty()
    {
        prompt.push_str("\nWorkspace context:\n");
        prompt.push_str(ctx.trim());
        prompt.push('\n');
    }

    prompt.push_str("\nUser request:\n");
    prompt.push_str(user_request.trim());
    prompt
}

/// Extract a JSON `TaskPlan` from raw LLM/CLI output (supports bare JSON or ```json fences)
/// and validate its structure and DAG acyclicity.
pub fn parse_and_validate_plan(raw_output: &str) -> Result<ValidatedPlan, PlannerError> {
    let json_slice = extract_json_object(raw_output)?;
    let plan: TaskPlan = serde_json::from_str(json_slice)?;
    validate_plan(plan)
}

/// Validate a `TaskPlan` in the runtime: checks IDs, dependencies, DAG acyclicity,
/// computes topological execution waves, and flags parallel file-write overlaps.
pub fn validate_plan(plan: TaskPlan) -> Result<ValidatedPlan, PlannerError> {
    if plan.goal.trim().is_empty() {
        return Err(PlannerError::EmptyGoal);
    }
    if plan.tasks.is_empty() {
        return Err(PlannerError::EmptyTasks);
    }

    let mut id_to_idx: HashMap<&str, usize> = HashMap::with_capacity(plan.tasks.len());
    for (idx, task) in plan.tasks.iter().enumerate() {
        if task.id.trim().is_empty() {
            return Err(PlannerError::EmptyTaskId);
        }
        if id_to_idx.insert(task.id.as_str(), idx).is_some() {
            return Err(PlannerError::DuplicateTaskId(task.id.clone()));
        }
    }

    // Build adjacency list and in-degree counts for Kahn's topological sort.
    let n = plan.tasks.len();
    let mut in_degree = vec![0usize; n];
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];

    for (idx, task) in plan.tasks.iter().enumerate() {
        let mut seen_deps = HashSet::new();
        for dep in &task.dependencies {
            if dep == &task.id {
                return Err(PlannerError::SelfDependency {
                    task_id: task.id.clone(),
                });
            }
            let &dep_idx = id_to_idx
                .get(dep.as_str())
                .ok_or_else(|| PlannerError::UnknownDependency {
                    task_id: task.id.clone(),
                    dependency: dep.clone(),
                })?;
            if seen_deps.insert(dep_idx) {
                dependents[dep_idx].push(idx);
                in_degree[idx] += 1;
            }
        }
    }

    let mut queue: VecDeque<usize> = in_degree
        .iter()
        .enumerate()
        .filter_map(|(i, &deg)| (deg == 0).then_some(i))
        .collect();

    let mut waves: Vec<Vec<String>> = Vec::new();
    let mut visited = 0usize;

    while !queue.is_empty() {
        let mut current_wave: Vec<usize> = queue.drain(..).collect();
        current_wave.sort_by(|&a, &b| {
            plan.tasks[b]
                .priority
                .cmp(&plan.tasks[a].priority)
                .then_with(|| plan.tasks[a].id.cmp(&plan.tasks[b].id))
        });

        let mut next_ready = Vec::new();
        let mut wave_ids = Vec::with_capacity(current_wave.len());
        for idx in current_wave {
            visited += 1;
            wave_ids.push(plan.tasks[idx].id.clone());
            for &child in &dependents[idx] {
                in_degree[child] -= 1;
                if in_degree[child] == 0 {
                    next_ready.push(child);
                }
            }
        }
        waves.push(wave_ids);
        queue.extend(next_ready);
    }

    if visited != n {
        let cyclic: Vec<String> = in_degree
            .iter()
            .enumerate()
            .filter_map(|(i, &deg)| (deg > 0).then_some(plan.tasks[i].id.clone()))
            .collect();
        return Err(PlannerError::CyclicDependencies(cyclic.join(", ")));
    }

    // Warn when two parallel tasks in the same wave declare overlapping affected files.
    let mut warnings = Vec::new();
    for (wave_idx, wave) in waves.iter().enumerate() {
        let mut file_owners: HashMap<String, Vec<String>> = HashMap::new();
        for task_id in wave {
            let task = &plan.tasks[id_to_idx[task_id.as_str()]];
            if !task.can_run_in_parallel {
                continue;
            }
            for file in &task.affected_files {
                let norm = file.replace('\\', "/");
                file_owners.entry(norm).or_default().push(task.id.clone());
            }
        }
        for (file, owners) in file_owners {
            if owners.len() > 1 {
                warnings.push(PlanWarning {
                    code: "parallel_file_overlap".to_string(),
                    message: format!(
                        "wave {} has parallel tasks [{}] touching the same file '{}'; isolate them with Git worktrees or add a dependency",
                        wave_idx + 1,
                        owners.join(", "),
                        file
                    ),
                });
            }
        }
    }

    Ok(ValidatedPlan {
        plan,
        waves,
        warnings,
    })
}

/// Helper to wrap a single prompt into a deterministic single-task validated plan.
pub fn single_task_plan(
    goal: impl Into<String>,
    task_kind: TaskKind,
    sandbox: SandboxPolicy,
) -> Result<ValidatedPlan, PlannerError> {
    let goal = goal.into();
    let mut task = PlannedTask::new("t1", "Execute request", goal.clone());
    task.task_kind = task_kind;
    task.sandbox = sandbox;
    validate_plan(TaskPlan {
        plan_id: Uuid::new_v4(),
        goal,
        requirements: Vec::new(),
        constraints: Vec::new(),
        tasks: vec![task],
        created_at: Utc::now(),
    })
}

fn extract_json_object(raw: &str) -> Result<&str, PlannerError> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        return Ok(trimmed);
    }

    // Strip fenced ```json ... ``` blocks when present.
    if let Some(fence_start) = trimmed.find("```") {
        let after_fence = &trimmed[fence_start + 3..];
        let body_start = after_fence
            .find('\n')
            .map(|i| fence_start + 3 + i + 1)
            .unwrap_or(fence_start + 3);
        if let Some(fence_end) = trimmed[body_start..].find("```") {
            let candidate = trimmed[body_start..body_start + fence_end].trim();
            if candidate.starts_with('{') && candidate.ends_with('}') {
                return Ok(candidate);
            }
        }
    }

    let first = trimmed
        .find('{')
        .ok_or_else(|| PlannerError::JsonExtract("no '{' found in planner output".to_string()))?;
    let last = trimmed
        .rfind('}')
        .ok_or_else(|| PlannerError::JsonExtract("no '}' found in planner output".to_string()))?;
    if last <= first {
        return Err(PlannerError::JsonExtract(
            "malformed JSON object delimiters".to_string(),
        ));
    }
    Ok(&trimmed[first..=last])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_json_computes_waves_and_warns_on_file_overlap() {
        let raw = r#"
Here is the execution plan:
```json
{
  "goal": "Implement and verify parser",
  "requirements": ["Parse JSONL", "Add unit tests"],
  "constraints": ["No unsafe code"],
  "tasks": [
    {
      "id": "t1",
      "title": "Implement core parser",
      "description": "Write parser in src/parser.rs",
      "task_kind": "coding",
      "dependencies": [],
      "affected_files": ["src/parser.rs"],
      "priority": "high"
    },
    {
      "id": "t2",
      "title": "Update docs",
      "description": "Document parser in src/parser.rs",
      "task_kind": "documentation",
      "dependencies": [],
      "affected_files": ["src/parser.rs"],
      "priority": "normal"
    },
    {
      "id": "t3",
      "title": "Run tests",
      "description": "Validate everything",
      "task_kind": "testing",
      "dependencies": ["t1", "t2"],
      "priority": "critical"
    }
  ]
}
```
"#;
        let validated = parse_and_validate_plan(raw).expect("valid plan");
        assert_eq!(
            validated.waves,
            vec![
                vec!["t1".to_string(), "t2".to_string()],
                vec!["t3".to_string()]
            ]
        );
        assert_eq!(validated.warnings.len(), 1);
        assert_eq!(validated.warnings[0].code, "parallel_file_overlap");
    }

    #[test]
    fn rejects_cyclic_and_unknown_dependencies() {
        let mut a = PlannedTask::new("a", "A", "Task A");
        a.dependencies = vec!["b".to_string()];
        let mut b = PlannedTask::new("b", "B", "Task B");
        b.dependencies = vec!["a".to_string()];

        let err = validate_plan(TaskPlan {
            plan_id: Uuid::new_v4(),
            goal: "Cycle test".to_string(),
            requirements: vec![],
            constraints: vec![],
            tasks: vec![a, b],
            created_at: Utc::now(),
        })
        .unwrap_err();
        assert!(matches!(err, PlannerError::CyclicDependencies(_)));

        let mut c = PlannedTask::new("c", "C", "Task C");
        c.dependencies = vec!["missing".to_string()];
        let err2 = validate_plan(TaskPlan {
            plan_id: Uuid::new_v4(),
            goal: "Missing dep".to_string(),
            requirements: vec![],
            constraints: vec![],
            tasks: vec![c],
            created_at: Utc::now(),
        })
        .unwrap_err();
        assert!(matches!(err2, PlannerError::UnknownDependency { .. }));
    }
}
