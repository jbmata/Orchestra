//! Normalized event schema and central broadcast EventBus for Orchestra.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;
use std::str::FromStr;
use tokio::sync::broadcast;
use uuid::Uuid;

/// Identifies an AI agent provider supported by the orchestrator.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentKind {
    Codex,
    Claude,
    Gemini,
    /// Google Antigravity CLI (`agy`).
    Antigravity,
    Custom(String),
}

impl AgentKind {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Gemini => "gemini",
            Self::Antigravity => "antigravity",
            Self::Custom(name) => name.as_str(),
        }
    }
}

impl fmt::Display for AgentKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AgentKind {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = s.trim().to_ascii_lowercase();
        Ok(match normalized.as_str() {
            "codex" | "openai" | "openai-codex" => Self::Codex,
            "claude" | "claude-code" | "anthropic" => Self::Claude,
            "gemini" | "gemini-cli" | "google" => Self::Gemini,
            "antigravity" | "antigravity-cli" | "agy" => Self::Antigravity,
            _ => Self::Custom(normalized),
        })
    }
}

/// Token and cost metrics normalized across providers.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: u64,
    #[serde(default)]
    pub cached_input_tokens: u64,
    #[serde(default)]
    pub cache_write_input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub reasoning_output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_cost_usd: Option<f64>,
}

/// Kind of filesystem change reported by an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileChangeKind {
    Add,
    Update,
    Delete,
}

/// Single file change emitted by an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    pub kind: FileChangeKind,
}

/// Lifecycle status for tool calls, commands, or file patches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    InProgress,
    Completed,
    Failed,
    Declined,
}

/// Execution lifecycle state for a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionState {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

/// Normalized event emitted by any `AgentBackend` adapter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    SessionStarted {
        provider_session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
    TurnStarted,
    TextDelta {
        text: String,
    },
    ReasoningDelta {
        text: String,
    },
    MessageCompleted {
        text: String,
    },
    ToolCallStarted {
        call_id: String,
        name: String,
        #[serde(default)]
        arguments: Value,
    },
    ToolCallCompleted {
        call_id: String,
        name: String,
        status: ToolStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    FileChanged {
        changes: Vec<FileChange>,
        status: ToolStatus,
    },
    PermissionRequested {
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    UsageReported {
        usage: TokenUsage,
    },
    ExecutionStateChanged {
        state: ExecutionState,
    },
    TurnCompleted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        final_text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<TokenUsage>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
    },
    TurnCancelled {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    RateLimitDetected {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_after_secs: Option<u64>,
    },
    Error {
        message: String,
        fatal: bool,
    },
    RawDiagnostic {
        source: String,
        payload: Value,
    },
}

/// Enveloped event distributed over the central `EventBus`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub event_id: Uuid,
    pub timestamp: DateTime<Utc>,
    pub task_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub agent: AgentKind,
    pub event: AgentEvent,
}

impl EventEnvelope {
    pub fn new(
        task_id: Uuid,
        session_id: Option<String>,
        agent: AgentKind,
        event: AgentEvent,
    ) -> Self {
        Self {
            event_id: Uuid::new_v4(),
            timestamp: Utc::now(),
            task_id,
            session_id,
            agent,
            event,
        }
    }
}

/// Central broadcast bus for normalized events across the runtime.
#[derive(Debug, Clone)]
pub struct EventBus {
    sender: broadcast::Sender<EventEnvelope>,
}

impl EventBus {
    pub const DEFAULT_CAPACITY: usize = 4096;

    pub fn new(capacity: usize) -> Self {
        let (sender, _) = broadcast::channel(capacity.max(16));
        Self { sender }
    }

    pub fn publish(&self, envelope: EventEnvelope) -> usize {
        self.sender.send(envelope).unwrap_or(0)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<EventEnvelope> {
        self.sender.subscribe()
    }

    pub fn subscriber_count(&self) -> usize {
        self.sender.receiver_count()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(Self::DEFAULT_CAPACITY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn event_bus_fans_out_normalized_events() {
        let bus = EventBus::default();
        let mut rx1 = bus.subscribe();
        let mut rx2 = bus.subscribe();
        assert_eq!(bus.subscriber_count(), 2);

        let task_id = Uuid::new_v4();
        let env = EventEnvelope::new(
            task_id,
            Some("sess-1".to_string()),
            AgentKind::Codex,
            AgentEvent::TextDelta {
                text: "hello".to_string(),
            },
        );
        let delivered = bus.publish(env.clone());
        assert_eq!(delivered, 2);

        let r1 = rx1.recv().await.expect("rx1 receives event");
        let r2 = rx2.recv().await.expect("rx2 receives event");
        assert_eq!(r1, env);
        assert_eq!(r2, env);
    }

    #[test]
    fn agent_kind_parsing_and_serialization_roundtrip() {
        assert_eq!("codex".parse::<AgentKind>().unwrap(), AgentKind::Codex);
        assert_eq!(
            "claude-code".parse::<AgentKind>().unwrap(),
            AgentKind::Claude
        );
        assert_eq!("gemini".parse::<AgentKind>().unwrap(), AgentKind::Gemini);
        assert_eq!("agy".parse::<AgentKind>().unwrap(), AgentKind::Antigravity);
        assert_eq!(AgentKind::Antigravity.to_string(), "antigravity");
        assert_eq!(
            "ollama".parse::<AgentKind>().unwrap(),
            AgentKind::Custom("ollama".to_string())
        );

        let event = AgentEvent::TextDelta {
            text: "chunk".to_string(),
        };
        let json = serde_json::to_string(&event).unwrap();
        let decoded: AgentEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, event);
    }
}
