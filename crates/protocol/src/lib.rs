//! Public UI contract, independent of the runtime and any editor host.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
pub const MAX_PROMPT_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, TS)]
#[serde(untagged)]
pub enum RequestId {
    Number(u32),
    String(String),
}

#[derive(Debug, Deserialize)]
pub struct Request {
    pub jsonrpc: String,
    pub id: Option<RequestId>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(deny_unknown_fields)]
pub struct InitializeParams {
    pub protocol_version: u32,
}

#[derive(Debug, Serialize, TS)]
pub struct InitializeResult {
    pub protocol_version: u32,
    pub server_version: String,
    pub workspace: String,
}

/// Permitted sandbox modes exposed to UI clients (`full-access` is intentionally forbidden).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxMode {
    ReadOnly,
    WorkspaceWrite,
}

/// Normalized reasoning / thinking depth translated to each provider's native CLI flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum EffortLevel {
    Low,
    Medium,
    High,
    Max,
}

/// Turn orchestration mode inside the unified chat composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum ExecutionMode {
    Auto,
    Single,
    Parallel,
}

#[derive(Debug, Serialize, TS)]
pub struct AgentSummary {
    pub agent: String,
    pub display_name: String,
    pub installed: bool,
    pub authenticated: bool,
    pub auth_status: String,
    pub version: Option<String>,
    pub known_models: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(deny_unknown_fields)]
pub struct StartTaskParams {
    pub prompt: String,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<EffortLevel>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub sandbox: Option<SandboxMode>,
    #[serde(default)]
    pub mode: Option<ExecutionMode>,
    #[serde(default)]
    pub use_worktrees: Option<bool>,
    #[serde(default)]
    pub max_concurrency: Option<u32>,
    #[serde(default)]
    pub idle_timeout_secs: Option<u32>,
    #[serde(default)]
    pub enforce_file_scope: Option<bool>,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(deny_unknown_fields)]
pub struct StartAgoraParams {
    pub prompt: String,
    #[serde(default)]
    pub rounds: Option<u32>,
    #[serde(default)]
    pub moderator: Option<String>,
    #[serde(default)]
    pub effort: Option<EffortLevel>,
    #[serde(default)]
    pub session_id: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(deny_unknown_fields)]
pub struct StartPlanParams {
    pub prompt: String,
    #[serde(default)]
    pub planner_agent: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<EffortLevel>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub sandbox: Option<SandboxMode>,
    #[serde(default)]
    pub use_worktrees: Option<bool>,
    #[serde(default)]
    pub max_concurrency: Option<u32>,
    #[serde(default)]
    pub max_per_agent: Option<u32>,
    #[serde(default)]
    pub idle_timeout_secs: Option<u32>,
    #[serde(default)]
    pub enforce_file_scope: Option<bool>,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ApplyWorktreeParams {
    pub target: String,
}

#[derive(Debug, Serialize, TS)]
pub struct WorktreeApplied {
    pub applied_sha: String,
}

#[derive(Debug, Deserialize, Serialize, TS)]
pub struct TaskStarted {
    pub run_id: String,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(deny_unknown_fields)]
pub struct CancelTaskParams {
    pub run_id: String,
}

#[derive(Debug, Serialize, TS)]
pub struct TaskCancelled {
    pub cancelled: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize, TS)]
pub struct AgoraTurnSummary {
    pub agent: String,
    pub succeeded: bool,
    pub response: String,
    pub error: Option<String>,
    pub duration_ms: u32,
}

#[derive(Debug, Clone, Deserialize, Serialize, TS)]
pub struct AgoraRoundSummary {
    pub round: u32,
    pub kind: String,
    pub contributions: Vec<AgoraTurnSummary>,
}

#[derive(Debug, Clone, Deserialize, Serialize, TS)]
pub struct GraphNodeSummary {
    pub id: String,
    pub title: String,
    pub dependencies: Vec<String>,
    pub affected_files: Vec<String>,
    pub wave: u32,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TaskEvent {
    Text {
        run_id: String,
        text: String,
        delta: bool,
    },
    Status {
        run_id: String,
        message: String,
    },
    AgoraCompleted {
        run_id: String,
        proposal: String,
        participants: Vec<String>,
        moderator: Option<String>,
        synthesis: String,
        rounds: Vec<AgoraRoundSummary>,
    },
    GraphStarted {
        run_id: String,
        goal: String,
        nodes: Vec<GraphNodeSummary>,
    },
    GraphNodeUpdated {
        run_id: String,
        node_id: String,
        state: String,
        agent: Option<String>,
        delta: Option<String>,
        output: Option<String>,
        error: Option<String>,
        worktree: Option<String>,
        result_commit: Option<String>,
    },
    Finished {
        run_id: String,
        session_id: Option<String>,
        text: Option<String>,
        error: Option<String>,
    },
}

/// Results and parameters are derived from Rust; transports stay host-specific.
pub fn typescript_definitions() -> String {
    let definitions = [
        RequestId::decl(&ts_rs::Config::default()),
        InitializeParams::decl(&ts_rs::Config::default()),
        InitializeResult::decl(&ts_rs::Config::default()),
        SandboxMode::decl(&ts_rs::Config::default()),
        EffortLevel::decl(&ts_rs::Config::default()),
        ExecutionMode::decl(&ts_rs::Config::default()),
        AgentSummary::decl(&ts_rs::Config::default()),
        StartTaskParams::decl(&ts_rs::Config::default()),
        StartAgoraParams::decl(&ts_rs::Config::default()),
        StartPlanParams::decl(&ts_rs::Config::default()),
        ApplyWorktreeParams::decl(&ts_rs::Config::default()),
        WorktreeApplied::decl(&ts_rs::Config::default()),
        TaskStarted::decl(&ts_rs::Config::default()),
        CancelTaskParams::decl(&ts_rs::Config::default()),
        TaskCancelled::decl(&ts_rs::Config::default()),
        AgoraTurnSummary::decl(&ts_rs::Config::default()),
        AgoraRoundSummary::decl(&ts_rs::Config::default()),
        GraphNodeSummary::decl(&ts_rs::Config::default()),
        TaskEvent::decl(&ts_rs::Config::default()),
    ];
    format!(
        "// Generated by orchestra-protocol. Run npm run generate; do not edit.\n\
         export const PROTOCOL_VERSION = {PROTOCOL_VERSION};\n\
         export const MAX_FRAME_BYTES = {MAX_FRAME_BYTES};\n{}\n",
        definitions
            .iter()
            .map(|decl| format!("export {decl}"))
            .collect::<Vec<_>>()
            .join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_in_types_match_the_rust_contract() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/src/protocol.ts");
        let checked_in = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
        assert_eq!(checked_in, typescript_definitions());
    }

    #[test]
    fn task_contract_rejects_undeclared_permissions_and_preserves_unicode() {
        let params: StartTaskParams = serde_json::from_str(
            r#"{"prompt":"Revisa acción 🦀","agent":null,"model":"gpt-5.3-codex","effort":"high"}"#,
        )
        .unwrap();
        assert_eq!(params.prompt, "Revisa acción 🦀");
        assert_eq!(params.model.as_deref(), Some("gpt-5.3-codex"));
        assert_eq!(params.effort, Some(EffortLevel::High));
        assert!(
            serde_json::from_str::<StartTaskParams>(
                r#"{"prompt":"x","agent":null,"sandbox":"full-access"}"#
            )
            .is_err()
        );
        let event = TaskEvent::Text {
            run_id: "run-1".into(),
            text: params.prompt,
            delta: true,
        };
        let json = serde_json::to_value(event).unwrap();
        assert_eq!(json["type"], "text");
        assert_eq!(json["text"], "Revisa acción 🦀");
    }
}
