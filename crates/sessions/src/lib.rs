//! Provider-agnostic session tracking, atomic locked persistence, corruption reporting,
//! and cross-provider context handoff.

use chrono::{DateTime, Utc};
use orchestra_events::{AgentKind, TokenUsage};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime};
use thiserror::Error;
use uuid::Uuid;

const LOCK_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);
const STALE_LOCK_AGE: Duration = Duration::from_secs(30);

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("session '{0}' was not found")]
    NotFound(Uuid),

    #[error("corrupted session file '{}': {message}", path.display())]
    CorruptedSession { path: PathBuf, message: String },

    #[error("timed out waiting for session lock '{}'", path.display())]
    LockTimeout { path: PathBuf },

    #[error("session persistence I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("session serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}

/// Diagnostic record for a session file that could not be parsed during lenient loading.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CorruptedSessionFile {
    pub path: PathBuf,
    pub message: String,
}

/// Maps a logical Orchestra session to a provider-specific native session/thread ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderSessionBinding {
    pub agent: AgentKind,
    pub provider_session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub last_used_at: DateTime<Utc>,
}

/// Recorded conversation turn stored independently of provider internal histories.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConversationTurn {
    pub task_id: Uuid,
    pub agent: AgentKind,
    pub prompt: String,
    pub response: String,
    pub timestamp: DateTime<Utc>,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
    #[serde(default)]
    pub files_changed: Vec<String>,
    /// True when recorded by an external orchestration step (Ágora or Multiagente DAG) so the
    /// next direct chat turn injects this turn's summary even if reusing the same provider.
    #[serde(default)]
    pub requires_handoff: bool,
}

/// Logical multi-agent session that survives provider switching.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrchestraSession {
    pub id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub working_dir: PathBuf,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_agent: Option<AgentKind>,
    #[serde(default)]
    pub provider_bindings: HashMap<AgentKind, ProviderSessionBinding>,
    #[serde(default)]
    pub turns: Vec<ConversationTurn>,
}

impl OrchestraSession {
    pub fn new(working_dir: PathBuf, name: Option<String>) -> Self {
        Self::with_id(Uuid::new_v4(), working_dir, name)
    }

    pub fn with_id(id: Uuid, working_dir: PathBuf, name: Option<String>) -> Self {
        let now = Utc::now();
        Self {
            id,
            name,
            working_dir,
            created_at: now,
            updated_at: now,
            active_agent: None,
            provider_bindings: HashMap::new(),
            turns: Vec::new(),
        }
    }

    pub fn provider_session_id(&self, agent: &AgentKind) -> Option<&str> {
        self.provider_bindings
            .get(agent)
            .map(|binding| binding.provider_session_id.as_str())
    }

    /// Merge concurrent updates from another writer without losing turns or provider bindings.
    fn merge_from(&mut self, incoming: &OrchestraSession) {
        if self.name.is_none() && incoming.name.is_some() {
            self.name = incoming.name.clone();
        }
        if incoming.updated_at >= self.updated_at {
            self.updated_at = incoming.updated_at;
            if incoming.active_agent.is_some() {
                self.active_agent = incoming.active_agent.clone();
            }
        }

        for (agent, binding) in &incoming.provider_bindings {
            match self.provider_bindings.get(agent) {
                Some(existing) if existing.last_used_at > binding.last_used_at => {}
                _ => {
                    self.provider_bindings
                        .insert(agent.clone(), binding.clone());
                }
            }
        }

        let mut seen_ids: HashSet<Uuid> = self.turns.iter().map(|t| t.task_id).collect();
        for turn in &incoming.turns {
            if seen_ids.insert(turn.task_id) {
                self.turns.push(turn.clone());
            }
        }
        self.turns.sort_by_key(|t| t.timestamp);
    }
}

/// RAII inter-process lock file guard ensuring concurrent writers coordinate safely.
struct FileLockGuard {
    path: PathBuf,
}

impl FileLockGuard {
    fn acquire(lock_path: PathBuf) -> Result<Self, SessionError> {
        let deadline = Instant::now() + LOCK_ACQUIRE_TIMEOUT;
        loop {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut file) => {
                    let _ = writeln!(file, "pid={}", std::process::id());
                    return Ok(Self { path: lock_path });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Recover stale lock left behind by a crashed process.
                    if let Ok(meta) = fs::metadata(&lock_path)
                        && let Ok(modified) = meta.modified()
                        && SystemTime::now()
                            .duration_since(modified)
                            .unwrap_or_default()
                            > STALE_LOCK_AGE
                    {
                        let _ = fs::remove_file(&lock_path);
                        continue;
                    }
                    if Instant::now() >= deadline {
                        return Err(SessionError::LockTimeout { path: lock_path });
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(err) => return Err(SessionError::Io(err)),
            }
        }
    }
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Manages logical Orchestra sessions in memory with locked, atomic JSON disk persistence.
#[derive(Debug, Default)]
pub struct SessionManager {
    sessions: HashMap<Uuid, OrchestraSession>,
    storage_dir: Option<PathBuf>,
}

impl SessionManager {
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Load all sessions from `storage_dir`. Returns an explicit error if any session JSON
    /// file is corrupted rather than silently hiding lost conversation history.
    pub fn with_storage_dir(storage_dir: PathBuf) -> Result<Self, SessionError> {
        let (manager, corrupted) = Self::with_storage_dir_lenient(storage_dir)?;
        if let Some(first) = corrupted.into_iter().next() {
            return Err(SessionError::CorruptedSession {
                path: first.path,
                message: first.message,
            });
        }
        Ok(manager)
    }

    /// Load valid sessions while explicitly returning a list of any corrupted files found.
    pub fn with_storage_dir_lenient(
        storage_dir: PathBuf,
    ) -> Result<(Self, Vec<CorruptedSessionFile>), SessionError> {
        fs::create_dir_all(&storage_dir)?;
        let mut sessions = HashMap::new();
        let mut corrupted = Vec::new();

        for entry in fs::read_dir(&storage_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let raw = match fs::read_to_string(&path) {
                Ok(text) => text,
                Err(err) => {
                    corrupted.push(CorruptedSessionFile {
                        path,
                        message: err.to_string(),
                    });
                    continue;
                }
            };
            match serde_json::from_str::<OrchestraSession>(&raw) {
                Ok(session) => {
                    sessions.insert(session.id, session);
                }
                Err(err) => {
                    corrupted.push(CorruptedSessionFile {
                        path,
                        message: err.to_string(),
                    });
                }
            }
        }

        corrupted.sort_by(|a, b| a.path.cmp(&b.path));
        Ok((
            Self {
                sessions,
                storage_dir: Some(storage_dir),
            },
            corrupted,
        ))
    }

    pub fn create_session(
        &mut self,
        working_dir: PathBuf,
        name: Option<String>,
    ) -> Result<OrchestraSession, SessionError> {
        self.create_session_with_id(Uuid::new_v4(), working_dir, name)
    }

    pub fn create_session_with_id(
        &mut self,
        id: Uuid,
        working_dir: PathBuf,
        name: Option<String>,
    ) -> Result<OrchestraSession, SessionError> {
        let session = OrchestraSession::with_id(id, working_dir, name);
        let persisted = self.persist_merged(&session)?;
        self.sessions.insert(persisted.id, persisted.clone());
        Ok(persisted)
    }

    pub fn get(&self, id: Uuid) -> Option<&OrchestraSession> {
        self.sessions.get(&id)
    }

    pub fn list(&self) -> Vec<OrchestraSession> {
        let mut all: Vec<OrchestraSession> = self.sessions.values().cloned().collect();
        all.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
        all
    }

    pub fn bind_provider_session(
        &mut self,
        session_id: Uuid,
        agent: AgentKind,
        provider_session_id: String,
        model: Option<String>,
    ) -> Result<(), SessionError> {
        let session = self
            .sessions
            .get_mut(&session_id)
            .ok_or(SessionError::NotFound(session_id))?;
        let now = Utc::now();
        session.active_agent = Some(agent.clone());
        session.updated_at = now;
        session.provider_bindings.insert(
            agent.clone(),
            ProviderSessionBinding {
                agent,
                provider_session_id,
                model,
                last_used_at: now,
            },
        );
        let snapshot = session.clone();
        let merged = self.persist_merged(&snapshot)?;
        self.sessions.insert(session_id, merged);
        Ok(())
    }

    pub fn record_turn(
        &mut self,
        session_id: Uuid,
        turn: ConversationTurn,
    ) -> Result<(), SessionError> {
        let session = self
            .sessions
            .get_mut(&session_id)
            .ok_or(SessionError::NotFound(session_id))?;
        session.active_agent = Some(turn.agent.clone());
        session.updated_at = Utc::now();
        session.turns.push(turn);
        let snapshot = session.clone();
        let merged = self.persist_merged(&snapshot)?;
        self.sessions.insert(session_id, merged);
        Ok(())
    }

    /// Synthesizes a compact context handoff block when switching to a different provider
    /// that does not yet have the latest turns in its own native history.
    pub fn build_handoff_prompt(
        &self,
        session_id: Uuid,
        target_agent: &AgentKind,
        new_prompt: &str,
        max_recent_turns: usize,
    ) -> Result<String, SessionError> {
        let session = self
            .sessions
            .get(&session_id)
            .ok_or(SessionError::NotFound(session_id))?;

        let needs_handoff = session
            .turns
            .last()
            .is_some_and(|last| &last.agent != target_agent || last.requires_handoff);
        if !needs_handoff || max_recent_turns == 0 {
            return Ok(new_prompt.to_string());
        }

        let start = session.turns.len().saturating_sub(max_recent_turns);
        let mut buf = String::from(
            "Context transferred from previous Orchestra turns (different agent provider or orchestration step):\n",
        );
        for turn in &session.turns[start..] {
            let summary = truncate_chars(&turn.response, 400);
            buf.push_str(&format!(
                "- [{}] Prompt: {}\n  Outcome: {}\n",
                turn.agent,
                truncate_chars(&turn.prompt, 180),
                summary
            ));
            if !turn.files_changed.is_empty() {
                buf.push_str(&format!(
                    "  Files changed: {}\n",
                    turn.files_changed.join(", ")
                ));
            }
        }
        buf.push_str("\nCurrent task:\n");
        buf.push_str(new_prompt);
        Ok(buf)
    }

    /// Build a compact conversation history summary for planner or Ágora prompts sharing this session.
    pub fn build_context_summary(
        &self,
        session_id: Uuid,
        max_recent_turns: usize,
    ) -> Option<String> {
        let session = self.sessions.get(&session_id)?;
        if session.turns.is_empty() || max_recent_turns == 0 {
            return None;
        }
        let start = session.turns.len().saturating_sub(max_recent_turns);
        let mut buf = String::from("Conversation history from the active Orchestra session:\n");
        for turn in &session.turns[start..] {
            buf.push_str(&format!(
                "- [{}] User: {}\n  Assistant: {}\n",
                turn.agent,
                truncate_chars(&turn.prompt, 240),
                truncate_chars(&turn.response, 500)
            ));
            if !turn.files_changed.is_empty() {
                buf.push_str(&format!(
                    "  Files changed: {}\n",
                    turn.files_changed.join(", ")
                ));
            }
        }
        Some(buf)
    }

    /// Acquire per-session lock, reload latest on-disk state, merge changes, and replace atomically.
    fn persist_merged(
        &self,
        local_session: &OrchestraSession,
    ) -> Result<OrchestraSession, SessionError> {
        let Some(dir) = &self.storage_dir else {
            return Ok(local_session.clone());
        };
        let path = session_file_path(dir, local_session.id);
        let lock_path = dir.join(format!("{}.lock", local_session.id));
        let _lock = FileLockGuard::acquire(lock_path)?;

        let mut merged = if path.exists() {
            let raw = fs::read_to_string(&path)?;
            let mut on_disk: OrchestraSession =
                serde_json::from_str(&raw).map_err(|err| SessionError::CorruptedSession {
                    path: path.clone(),
                    message: err.to_string(),
                })?;
            on_disk.merge_from(local_session);
            on_disk
        } else {
            local_session.clone()
        };
        merged.turns.sort_by_key(|t| t.timestamp);

        let json = serde_json::to_string_pretty(&merged)?;
        atomic_write_file(&path, json.as_bytes())?;
        Ok(merged)
    }
}

fn atomic_write_file(target: &Path, bytes: &[u8]) -> Result<(), SessionError> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let tmp_name = format!(
        ".{}.tmp.{}",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("session"),
        Uuid::new_v4().simple()
    );
    let tmp_path = parent.join(tmp_name);

    {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(SessionError::Io(err));
    }
    Ok(())
}

fn session_file_path(dir: &Path, id: Uuid) -> PathBuf {
    dir.join(format!("{id}.json"))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut iter = text.chars();
    let collected: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn persists_and_builds_cross_provider_handoff() {
        let dir = tempdir().unwrap();
        let mut mgr = SessionManager::with_storage_dir(dir.path().to_path_buf()).unwrap();
        let sess = mgr
            .create_session(PathBuf::from("/workspace"), Some("demo".to_string()))
            .unwrap();

        mgr.bind_provider_session(sess.id, AgentKind::Codex, "thread-abc".to_string(), None)
            .unwrap();
        mgr.record_turn(
            sess.id,
            ConversationTurn {
                task_id: Uuid::new_v4(),
                agent: AgentKind::Codex,
                prompt: "Implement parser".to_string(),
                response: "Implemented JSONL parser in src/parser.rs".to_string(),
                timestamp: Utc::now(),
                duration_ms: 1400,
                usage: None,
                files_changed: vec!["src/parser.rs".to_string()],
                requires_handoff: false,
            },
        )
        .unwrap();

        let reloaded = SessionManager::with_storage_dir(dir.path().to_path_buf()).unwrap();
        let loaded = reloaded.get(sess.id).expect("session reloaded");
        assert_eq!(
            loaded.provider_session_id(&AgentKind::Codex),
            Some("thread-abc")
        );

        let same = reloaded
            .build_handoff_prompt(sess.id, &AgentKind::Codex, "Add tests", 3)
            .unwrap();
        assert_eq!(same, "Add tests");

        let handoff = reloaded
            .build_handoff_prompt(sess.id, &AgentKind::Claude, "Review parser", 3)
            .unwrap();
        assert!(handoff.contains("Context transferred"));
        assert!(handoff.contains("src/parser.rs"));
        assert!(handoff.contains("Review parser"));
    }

    #[test]
    fn merges_concurrent_writers_without_losing_turns_and_reports_corruption() {
        let dir = tempdir().unwrap();
        let storage = dir.path().join("sessions");

        let mut first = SessionManager::with_storage_dir(storage.clone()).unwrap();
        let id = first
            .create_session(dir.path().to_path_buf(), None)
            .unwrap()
            .id;
        let mut second = SessionManager::with_storage_dir(storage.clone()).unwrap();

        first
            .record_turn(
                id,
                ConversationTurn {
                    task_id: Uuid::new_v4(),
                    agent: AgentKind::Codex,
                    prompt: "turn 1".to_string(),
                    response: "resp 1".to_string(),
                    timestamp: Utc::now(),
                    duration_ms: 10,
                    usage: None,
                    files_changed: vec![],
                    requires_handoff: false,
                },
            )
            .unwrap();

        second
            .record_turn(
                id,
                ConversationTurn {
                    task_id: Uuid::new_v4(),
                    agent: AgentKind::Claude,
                    prompt: "turn 2".to_string(),
                    response: "resp 2".to_string(),
                    timestamp: Utc::now(),
                    duration_ms: 12,
                    usage: None,
                    files_changed: vec![],
                    requires_handoff: false,
                },
            )
            .unwrap();

        let reloaded = SessionManager::with_storage_dir(storage.clone()).unwrap();
        let turns = &reloaded.get(id).unwrap().turns;
        assert_eq!(turns.len(), 2, "both concurrent writers must be preserved");

        // Corrupt JSON must NOT be silently ignored.
        fs::write(storage.join(format!("{id}.json")), "{").unwrap();
        let err = SessionManager::with_storage_dir(storage.clone()).unwrap_err();
        assert!(matches!(err, SessionError::CorruptedSession { .. }));

        let (lenient_mgr, corrupted) = SessionManager::with_storage_dir_lenient(storage).unwrap();
        assert!(lenient_mgr.list().is_empty());
        assert_eq!(corrupted.len(), 1);
    }
}
