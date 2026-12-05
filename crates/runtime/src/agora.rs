//! Multi-agent structured deliberation ("Ágora"): all available (or selected) agents
//! analyze a user proposal independently, debate each other's arguments across rounds,
//! and optionally converge into a moderator synthesis — strictly in read-only mode.

use chrono::{DateTime, Utc};
use futures::future::join_all;
use orchestra_agent_api::{AuthStatus, ReasoningEffort, SandboxPolicy, TaskKind};
use orchestra_events::AgentKind;
use orchestra_memory::SessionMemoryInput;
use orchestra_sandbox::PolicyDecision;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Instant;
use thiserror::Error;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{OrchestraRuntime, RunTaskRequest, RuntimeError};

/// Maximum number of debate rounds permitted in a single Ágora session.
pub const MAX_AGORA_ROUNDS: usize = 5;

/// Errors specific to Ágora deliberation setup and execution.
#[derive(Debug, Error)]
pub enum AgoraError {
    #[error("proposal cannot be empty")]
    EmptyProposal,

    #[error("rounds must be between 1 and {MAX_AGORA_ROUNDS} (got {0})")]
    InvalidRounds(usize),

    #[error("min_agents must be at least 1")]
    InvalidMinAgents,

    #[error(
        "not enough eligible agents for Agora: need at least {required}, found {available} ({details})"
    )]
    NotEnoughAgents {
        required: usize,
        available: usize,
        details: String,
    },

    #[error("Agora debate cancelled")]
    Cancelled,

    #[error("no agent produced a successful contribution in round {round}: {details}")]
    AllAgentsFailed { round: usize, details: String },
}

/// Configuration for running an Ágora multi-agent debate on a proposal.
#[derive(Debug, Clone)]
pub struct AgoraRequest {
    pub proposal: String,
    pub working_dir: PathBuf,
    /// Explicit participants; if empty, all detected eligible agents participate.
    pub participants: Vec<AgentKind>,
    /// Number of debate rounds (Round 1 = independent opening positions; Rounds 2..N = cross-rebuttal).
    pub rounds: usize,
    /// Optional moderator agent for the final synthesis. If `None`, chosen automatically from participants.
    pub moderator: Option<AgentKind>,
    /// Whether to run a final synthesis pass consolidating consensus, disagreements, and next steps.
    pub synthesize: bool,
    /// Minimum number of eligible agents required to start the debate (default: 2).
    pub min_agents: usize,
    /// Optional per-turn timeout in seconds for each agent contribution.
    pub timeout_secs: Option<u64>,
    /// Optional normalized reasoning effort forwarded to every participating agent.
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Optional active Orchestra session whose prior turns should inform the debate.
    pub session_id: Option<Uuid>,
    /// Whether agents with `AuthStatus::Unknown` are allowed to participate (default: true).
    pub allow_unknown_auth: bool,
    /// Whether to include bounded project memory summary in Round 1 prompts (default: true).
    pub inject_memory_summary: bool,
    /// Whether to record the final Ágora synthesis in the project's `MemoryStore` (default: true).
    pub record_memory: bool,
}

impl AgoraRequest {
    pub fn new(proposal: impl Into<String>, working_dir: PathBuf) -> Self {
        Self {
            proposal: proposal.into(),
            working_dir,
            participants: Vec::new(),
            rounds: 2,
            moderator: None,
            synthesize: true,
            min_agents: 2,
            timeout_secs: Some(180),
            reasoning_effort: None,
            session_id: None,
            allow_unknown_auth: true,
            inject_memory_summary: true,
            record_memory: true,
        }
    }
}

/// Kind of deliberation round in an Ágora session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgoraRoundKind {
    Opening,
    Rebuttal,
}

/// An agent excluded from participating during discovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgoraSkippedAgent {
    pub agent: AgentKind,
    pub reason: String,
}

/// One agent's intervention in a given Ágora round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgoraContribution {
    pub round: usize,
    pub agent: AgentKind,
    pub succeeded: bool,
    pub response: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub duration_ms: u64,
}

/// Completed round containing all concurrent participant contributions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgoraRound {
    pub round: usize,
    pub kind: AgoraRoundKind,
    pub contributions: Vec<AgoraContribution>,
    pub duration_ms: u64,
}

/// Moderator's final synthesis after all debate rounds complete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgoraSynthesis {
    pub moderator: AgentKind,
    pub summary: String,
    pub duration_ms: u64,
}

/// Full structured result of an Ágora multi-agent debate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgoraReport {
    pub agora_id: Uuid,
    pub proposal: String,
    pub participants: Vec<AgentKind>,
    pub skipped_agents: Vec<AgoraSkippedAgent>,
    pub rounds: Vec<AgoraRound>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synthesis: Option<AgoraSynthesis>,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
    pub duration_ms: u64,
}

/// Live lifecycle notifications emitted while an Ágora session progresses.
#[derive(Debug, Clone)]
pub enum AgoraProgress {
    ParticipantsResolved {
        participants: Vec<AgentKind>,
        skipped: Vec<AgoraSkippedAgent>,
    },
    RoundStarted {
        round: usize,
        total_rounds: usize,
        kind: AgoraRoundKind,
        participants: Vec<AgentKind>,
    },
    ContributionFinished {
        round: usize,
        agent: AgentKind,
        succeeded: bool,
        duration_ms: u64,
        error: Option<String>,
    },
    SynthesisStarted {
        moderator: AgentKind,
    },
    SynthesisFinished {
        moderator: AgentKind,
        succeeded: bool,
        duration_ms: u64,
    },
}

impl OrchestraRuntime {
    /// Run an Ágora multi-agent deliberation where all eligible (or requested) agents
    /// evaluate a proposal, debate each other across rounds, and optionally synthesize consensus.
    pub async fn run_agora(
        &self,
        request: AgoraRequest,
        cancel: CancellationToken,
    ) -> Result<AgoraReport, RuntimeError> {
        self.run_agora_with_progress(request, cancel, |_| {}).await
    }

    /// Same as [`Self::run_agora`], invoking `on_progress` as rounds and synthesis progress.
    pub async fn run_agora_with_progress<F>(
        &self,
        request: AgoraRequest,
        cancel: CancellationToken,
        mut on_progress: F,
    ) -> Result<AgoraReport, RuntimeError>
    where
        F: FnMut(AgoraProgress),
    {
        let proposal = request.proposal.trim().to_string();
        if proposal.is_empty() {
            return Err(AgoraError::EmptyProposal.into());
        }
        if request.rounds == 0 || request.rounds > MAX_AGORA_ROUNDS {
            return Err(AgoraError::InvalidRounds(request.rounds).into());
        }
        if request.min_agents == 0 {
            return Err(AgoraError::InvalidMinAgents.into());
        }
        if cancel.is_cancelled() {
            return Err(AgoraError::Cancelled.into());
        }

        let started_at = Utc::now();
        let started_instant = Instant::now();
        let agora_id = Uuid::new_v4();

        // 1. Resolve participants (explicit list or auto-detect all eligible agents).
        let (participants, skipped_agents) = self.resolve_agora_participants(&request).await?;
        if participants.len() < request.min_agents {
            let details = if skipped_agents.is_empty() {
                "no registered agents".to_string()
            } else {
                skipped_agents
                    .iter()
                    .map(|s| format!("{}: {}", s.agent, s.reason))
                    .collect::<Vec<_>>()
                    .join("; ")
            };
            return Err(AgoraError::NotEnoughAgents {
                required: request.min_agents,
                available: participants.len(),
                details,
            }
            .into());
        }

        on_progress(AgoraProgress::ParticipantsResolved {
            participants: participants.clone(),
            skipped: skipped_agents.clone(),
        });

        // Audit Ágora dispatch.
        {
            let mut audit = self.audit_log.write().await;
            let _ = audit.record(
                None,
                "agora_debate",
                request.working_dir.display().to_string(),
                PolicyDecision::Allow,
                format!(
                    "agora_id={agora_id} participants=[{}] rounds={}",
                    participants
                        .iter()
                        .map(AgentKind::as_str)
                        .collect::<Vec<_>>()
                        .join(","),
                    request.rounds
                ),
            );
        }

        let mut context_blocks = Vec::new();
        if let Some(sid) = request.session_id
            && let Some(session_ctx) = self.session_context_summary(sid, 6).await
        {
            context_blocks.push(session_ctx);
        }
        if request.inject_memory_summary
            && let Some(mem) = self.load_memory_summary_text().await
            && !mem.trim().is_empty()
        {
            context_blocks.push(mem);
        }
        let memory_summary = if context_blocks.is_empty() {
            None
        } else {
            Some(context_blocks.join("\n\n"))
        };

        // 2. Execute deliberation rounds (concurrently across participants per round).
        let mut rounds: Vec<AgoraRound> = Vec::with_capacity(request.rounds);
        for round_num in 1..=request.rounds {
            if cancel.is_cancelled() {
                return Err(AgoraError::Cancelled.into());
            }

            let kind = if round_num == 1 {
                AgoraRoundKind::Opening
            } else {
                AgoraRoundKind::Rebuttal
            };

            on_progress(AgoraProgress::RoundStarted {
                round: round_num,
                total_rounds: request.rounds,
                kind,
                participants: participants.clone(),
            });

            let round_started = Instant::now();
            let prev_rounds_snapshot = rounds.clone();

            let turn_futures = participants.iter().map(|agent| {
                let agent = agent.clone();
                let prompt = match kind {
                    AgoraRoundKind::Opening => build_opening_prompt(
                        &proposal,
                        &agent,
                        &participants,
                        memory_summary.as_deref(),
                    ),
                    AgoraRoundKind::Rebuttal => build_rebuttal_prompt(
                        &proposal,
                        &agent,
                        round_num,
                        request.rounds,
                        &prev_rounds_snapshot,
                    ),
                };
                let working_dir = request.working_dir.clone();
                let timeout_secs = request.timeout_secs;
                let reasoning_effort = request.reasoning_effort;
                let allow_unknown_auth = request.allow_unknown_auth;
                let cancel_child = cancel.clone();

                async move {
                    let turn_start = Instant::now();
                    let mut req = RunTaskRequest::new(prompt, working_dir);
                    req.task_kind = TaskKind::Architecture;
                    req.forced_agent = Some(agent.clone());
                    req.sandbox = SandboxPolicy::ReadOnly;
                    req.timeout_secs = timeout_secs;
                    req.reasoning_effort = reasoning_effort;
                    req.allow_unknown_auth = allow_unknown_auth;
                    req.inject_memory_summary = false;

                    match self.execute(req, cancel_child).await {
                        Ok(outcome) => AgoraContribution {
                            round: round_num,
                            agent,
                            succeeded: true,
                            response: outcome.result.final_text,
                            error: None,
                            duration_ms: outcome.result.duration_ms,
                        },
                        Err(err) => AgoraContribution {
                            round: round_num,
                            agent,
                            succeeded: false,
                            response: String::new(),
                            error: Some(err.to_string()),
                            duration_ms: turn_start.elapsed().as_millis() as u64,
                        },
                    }
                }
            });

            let contributions = join_all(turn_futures).await;
            if cancel.is_cancelled() {
                return Err(AgoraError::Cancelled.into());
            }

            for c in &contributions {
                on_progress(AgoraProgress::ContributionFinished {
                    round: round_num,
                    agent: c.agent.clone(),
                    succeeded: c.succeeded,
                    duration_ms: c.duration_ms,
                    error: c.error.clone(),
                });
            }

            let any_success = contributions.iter().any(|c| c.succeeded);
            if !any_success {
                let details = contributions
                    .iter()
                    .map(|c| {
                        format!(
                            "{}: {}",
                            c.agent,
                            c.error.as_deref().unwrap_or("unknown error")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                return Err(AgoraError::AllAgentsFailed {
                    round: round_num,
                    details,
                }
                .into());
            }

            rounds.push(AgoraRound {
                round: round_num,
                kind,
                contributions,
                duration_ms: round_started.elapsed().as_millis() as u64,
            });
        }

        // 3. Optional moderator synthesis pass.
        let synthesis = if request.synthesize {
            if cancel.is_cancelled() {
                return Err(AgoraError::Cancelled.into());
            }
            let moderator = select_moderator(&request.moderator, &participants, &rounds);
            on_progress(AgoraProgress::SynthesisStarted {
                moderator: moderator.clone(),
            });

            let synth_started = Instant::now();
            let synth_prompt = build_synthesis_prompt(&proposal, &participants, &rounds);
            let mut req = RunTaskRequest::new(synth_prompt, request.working_dir.clone());
            req.task_kind = TaskKind::Architecture;
            req.forced_agent = Some(moderator.clone());
            req.sandbox = SandboxPolicy::ReadOnly;
            req.timeout_secs = request.timeout_secs;
            req.reasoning_effort = request.reasoning_effort;
            req.allow_unknown_auth = request.allow_unknown_auth;
            req.inject_memory_summary = false;

            match self.execute(req, cancel.clone()).await {
                Ok(outcome) => {
                    let duration_ms = outcome.result.duration_ms;
                    on_progress(AgoraProgress::SynthesisFinished {
                        moderator: moderator.clone(),
                        succeeded: true,
                        duration_ms,
                    });
                    Some(AgoraSynthesis {
                        moderator,
                        summary: outcome.result.final_text,
                        duration_ms,
                    })
                }
                Err(err) => {
                    if cancel.is_cancelled() {
                        return Err(AgoraError::Cancelled.into());
                    }
                    let duration_ms = synth_started.elapsed().as_millis() as u64;
                    on_progress(AgoraProgress::SynthesisFinished {
                        moderator: moderator.clone(),
                        succeeded: false,
                        duration_ms,
                    });
                    tracing::warn!(
                        "Agora synthesis by {} failed: {err}; returning debate transcript without synthesis",
                        moderator
                    );
                    None
                }
            }
        } else {
            None
        };

        // 4. Persist synthesis into local project memory if enabled.
        if request.record_memory
            && let (Some(mem), Some(synth)) = (&self.memory, &synthesis)
        {
            let project_scope = request
                .working_dir
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("workspace")
                .to_string();
            let mut guard = mem.write().await;
            let _ = guard.record_session_memory(SessionMemoryInput {
                session_id: format!("agora-{agora_id}"),
                project_scope,
                agent: synth.moderator.clone(),
                slug_hint: Some("agora-debate".to_string()),
                summary: synth.summary.clone(),
                raw_memory: format!(
                    "Agora Proposal: {proposal}\nParticipants: {}\n\nSynthesis ({}):\n{}",
                    participants
                        .iter()
                        .map(AgentKind::as_str)
                        .collect::<Vec<_>>()
                        .join(", "),
                    synth.moderator,
                    synth.summary
                ),
                key_files: Vec::new(),
            });
        }

        let finished_at = Utc::now();
        Ok(AgoraReport {
            agora_id,
            proposal,
            participants,
            skipped_agents,
            rounds,
            synthesis,
            started_at,
            finished_at,
            duration_ms: started_instant.elapsed().as_millis() as u64,
        })
    }

    async fn resolve_agora_participants(
        &self,
        request: &AgoraRequest,
    ) -> Result<(Vec<AgentKind>, Vec<AgoraSkippedAgent>), RuntimeError> {
        if !request.participants.is_empty() {
            let mut chosen = Vec::new();
            for agent in &request.participants {
                if !self.backends.contains_key(agent) {
                    return Err(RuntimeError::UnknownAgent(agent.clone()));
                }
                if !chosen.contains(agent) {
                    chosen.push(agent.clone());
                }
            }
            return Ok((chosen, Vec::new()));
        }

        let diagnostics = self.detect_all().await;
        let mut eligible = Vec::new();
        let mut skipped = Vec::new();

        for diag in diagnostics {
            if !diag.availability.installed {
                skipped.push(AgoraSkippedAgent {
                    agent: diag.agent,
                    reason: "CLI not installed".to_string(),
                });
                continue;
            }
            match diag.auth {
                AuthStatus::Authenticated { .. } => eligible.push(diag.agent),
                AuthStatus::Unknown { reason } => {
                    if request.allow_unknown_auth {
                        eligible.push(diag.agent);
                    } else {
                        skipped.push(AgoraSkippedAgent {
                            agent: diag.agent,
                            reason: format!("auth status unknown: {reason}"),
                        });
                    }
                }
                AuthStatus::Unauthenticated { reason } => {
                    skipped.push(AgoraSkippedAgent {
                        agent: diag.agent,
                        reason: reason.unwrap_or_else(|| "not authenticated".to_string()),
                    });
                }
            }
        }

        Ok((eligible, skipped))
    }
}

fn select_moderator(
    requested: &Option<AgentKind>,
    participants: &[AgentKind],
    rounds: &[AgoraRound],
) -> AgentKind {
    // Prefer an explicitly requested moderator if it succeeded in at least one round.
    if let Some(req_mod) = requested
        && rounds.iter().any(|r| {
            r.contributions
                .iter()
                .any(|c| &c.agent == req_mod && c.succeeded)
        })
    {
        return req_mod.clone();
    }

    // Otherwise pick the first participant that succeeded in the latest round.
    if let Some(last) = rounds.last()
        && let Some(first_ok) = last.contributions.iter().find(|c| c.succeeded)
    {
        return first_ok.agent.clone();
    }

    // Fallback to requested or first participant.
    requested
        .clone()
        .unwrap_or_else(|| participants[0].clone())
}

/// Build the Round 1 (opening position) prompt for a specific participating agent.
pub fn build_opening_prompt(
    proposal: &str,
    agent: &AgentKind,
    participants: &[AgentKind],
    memory_summary: Option<&str>,
) -> String {
    let others: Vec<&str> = participants
        .iter()
        .filter(|a| *a != agent)
        .map(AgentKind::as_str)
        .collect();
    let others_str = if others.is_empty() {
        "(ninguno)".to_string()
    } else {
        others.join(", ")
    };

    let mut prompt = String::new();
    if let Some(summary) = memory_summary
        && !summary.trim().is_empty()
    {
        prompt.push_str("========= MEMORY_SUMMARY BEGINS =========\n");
        prompt.push_str(summary.trim());
        prompt.push_str("\n========= MEMORY_SUMMARY ENDS =========\n\n");
    }

    prompt.push_str(&format!(
        "Estás participando en el ÁGORA de Orchestra como el agente '{agent}'.\n\
         Otros agentes participantes en este debate: {others_str}.\n\
         Modo estricto: SOLO LECTURA (no modifiques archivos).\n\n\
         === PROPUESTA A DEBATIR ===\n\
         {proposal}\n\n\
         === INSTRUCCIONES (RONDA 1 — POSTURA INICIAL INDEPENDIENTE) ===\n\
         Expón tu análisis crítico e independiente antes de leer a los demás agentes. Sé concreto y directo:\n\
         1. Valoración general: qué funciona bien y qué es débil en la propuesta.\n\
         2. Riesgos técnicos, de arquitectura o de alcance.\n\
         3. Mejoras concretas o enfoques alternativos.\n\
         4. Recomendación clara (aprobar, aprobar con cambios, o replantear)."
    ));
    prompt
}

/// Build a Round 2..N (rebuttal / cross-examination) prompt including prior rounds' transcript.
pub fn build_rebuttal_prompt(
    proposal: &str,
    agent: &AgentKind,
    round_num: usize,
    total_rounds: usize,
    previous_rounds: &[AgoraRound],
) -> String {
    let transcript = format_debate_transcript(previous_rounds, Some(agent));
    format!(
        "Estás participando en el ÁGORA de Orchestra como el agente '{agent}'.\n\
         Ronda {round_num} de {total_rounds} — RÉPLICA Y DEBATE CRUZADO.\n\
         Modo estricto: SOLO LECTURA (no modifiques archivos).\n\n\
         === PROPUESTA ORIGINAL ===\n\
         {proposal}\n\n\
         === INTERVENCIONES ANTERIORES ===\n\
         {transcript}\n\
         === INSTRUCCIONES (RONDA {round_num}) ===\n\
         Debate directamente con los argumentos de los otros agentes:\n\
         1. Puntos de los otros agentes con los que estás de acuerdo (y por qué).\n\
         2. Objeciones o discrepancias concretas frente a sus argumentos.\n\
         3. Trade-offs clave que el usuario debe decidir.\n\
         4. Tu postura revisada tras escuchar a los demás."
    )
}

/// Build the final moderator synthesis prompt over the full debate transcript.
pub fn build_synthesis_prompt(
    proposal: &str,
    participants: &[AgentKind],
    rounds: &[AgoraRound],
) -> String {
    let transcript = format_debate_transcript(rounds, None);
    let list = participants
        .iter()
        .map(AgentKind::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Actúas como MODERADOR del ÁGORA de Orchestra.\n\
         Agentes que debatieron: {list}.\n\
         Modo estricto: SOLO LECTURA (no modifiques archivos).\n\n\
         === PROPUESTA ORIGINAL ===\n\
         {proposal}\n\n\
         === TRANSCRIPCIÓN COMPLETA DEL DEBATE ===\n\
         {transcript}\n\
         === INSTRUCCIONES (SÍNTESIS FINAL) ===\n\
         Sintetiza con neutralidad y precisión el resultado del debate:\n\
         1. Puntos de consenso entre agentes.\n\
         2. Discrepancias abiertas y trade-offs (indicando qué agente defiende cada opción).\n\
         3. Riesgos críticos que requieren mitigación.\n\
         4. Recomendación final accionable y próximos pasos concretos."
    )
}

fn format_debate_transcript(rounds: &[AgoraRound], viewer: Option<&AgentKind>) -> String {
    let mut out = String::new();
    for round in rounds {
        let label = match round.kind {
            AgoraRoundKind::Opening => "Posturas iniciales",
            AgoraRoundKind::Rebuttal => "Réplica y debate",
        };
        out.push_str(&format!("--- Ronda {} ({label}) ---\n", round.round));
        for c in &round.contributions {
            let tag = if viewer.is_some_and(|v| v == &c.agent) {
                format!("[{} (tu intervención anterior)]", c.agent)
            } else {
                format!("[{}]", c.agent)
            };
            if c.succeeded {
                out.push_str(&format!("{tag}:\n{}\n\n", c.response.trim()));
            } else {
                let err = c.error.as_deref().unwrap_or("failed");
                out.push_str(&format!("{tag}: (sin respuesta — error: {err})\n\n"));
            }
        }
    }
    out
}

/// Render a human-readable Markdown summary of a completed `AgoraReport`.
pub fn format_agora_report_markdown(report: &AgoraReport) -> String {
    let mut out = String::new();
    out.push_str("# Ágora de Orchestra\n\n");
    out.push_str(&format!("**Propuesta:** {}\n\n", report.proposal));
    out.push_str(&format!(
        "**Participantes:** {}\n",
        report
            .participants
            .iter()
            .map(AgentKind::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    ));
    if !report.skipped_agents.is_empty() {
        let skipped = report
            .skipped_agents
            .iter()
            .map(|s| format!("{} ({})", s.agent, s.reason))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!("**Omitidos:** {skipped}\n"));
    }
    out.push_str(&format!("**Duración total:** {}ms\n\n", report.duration_ms));

    for round in &report.rounds {
        let kind_label = match round.kind {
            AgoraRoundKind::Opening => "Posturas iniciales",
            AgoraRoundKind::Rebuttal => "Réplica y debate cruzado",
        };
        out.push_str(&format!(
            "## Ronda {} — {kind_label} ({}ms)\n\n",
            round.round, round.duration_ms
        ));
        for c in &round.contributions {
            if c.succeeded {
                out.push_str(&format!(
                    "### {} ({}ms)\n{}\n\n",
                    c.agent,
                    c.duration_ms,
                    c.response.trim()
                ));
            } else {
                out.push_str(&format!(
                    "### {} (ERROR — {}ms)\n> {}\n\n",
                    c.agent,
                    c.duration_ms,
                    c.error.as_deref().unwrap_or("unknown error")
                ));
            }
        }
    }

    if let Some(synth) = &report.synthesis {
        out.push_str(&format!(
            "## Síntesis del Ágora (Moderador: {}, {}ms)\n\n{}\n",
            synth.moderator,
            synth.duration_ms,
            synth.summary.trim()
        ));
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_prompt_lists_other_participants_and_memory() {
        let participants = vec![AgentKind::Codex, AgentKind::Claude, AgentKind::Gemini];
        let prompt = build_opening_prompt(
            "Migrar la caché a SQLite",
            &AgentKind::Claude,
            &participants,
            Some("Usar Rust puro"),
        );
        assert!(prompt.contains("MEMORY_SUMMARY BEGINS"));
        assert!(prompt.contains("Usar Rust puro"));
        assert!(prompt.contains("agente 'claude'"));
        assert!(prompt.contains("codex, gemini"));
        assert!(prompt.contains("Migrar la caché a SQLite"));
    }

    #[test]
    fn rebuttal_prompt_tags_own_previous_turn_and_includes_others() {
        let round1 = AgoraRound {
            round: 1,
            kind: AgoraRoundKind::Opening,
            contributions: vec![
                AgoraContribution {
                    round: 1,
                    agent: AgentKind::Codex,
                    succeeded: true,
                    response: "Prefiero SQLite embebido.".to_string(),
                    error: None,
                    duration_ms: 100,
                },
                AgoraContribution {
                    round: 1,
                    agent: AgentKind::Claude,
                    succeeded: true,
                    response: "Cuidado con bloqueos concurrentes.".to_string(),
                    error: None,
                    duration_ms: 120,
                },
            ],
            duration_ms: 120,
        };

        let prompt = build_rebuttal_prompt(
            "Migrar la caché a SQLite",
            &AgentKind::Codex,
            2,
            2,
            &[round1],
        );
        assert!(prompt.contains("[codex (tu intervención anterior)]"));
        assert!(prompt.contains("[claude]:"));
        assert!(prompt.contains("Cuidado con bloqueos concurrentes."));
    }

    #[test]
    fn select_moderator_prefers_successful_requested_agent() {
        let round1 = AgoraRound {
            round: 1,
            kind: AgoraRoundKind::Opening,
            contributions: vec![
                AgoraContribution {
                    round: 1,
                    agent: AgentKind::Codex,
                    succeeded: false,
                    response: String::new(),
                    error: Some("timeout".to_string()),
                    duration_ms: 100,
                },
                AgoraContribution {
                    round: 1,
                    agent: AgentKind::Gemini,
                    succeeded: true,
                    response: "OK".to_string(),
                    error: None,
                    duration_ms: 90,
                },
            ],
            duration_ms: 100,
        };
        let participants = vec![AgentKind::Codex, AgentKind::Gemini];

        // Requested failed -> falls back to first successful in latest round.
        assert_eq!(
            select_moderator(
                &Some(AgentKind::Codex),
                &participants,
                std::slice::from_ref(&round1)
            ),
            AgentKind::Gemini
        );
        // Requested succeeded -> kept.
        assert_eq!(
            select_moderator(&Some(AgentKind::Gemini), &participants, &[round1]),
            AgentKind::Gemini
        );
    }

    #[tokio::test]
    async fn empty_proposal_and_invalid_rounds_are_rejected() {
        let rt = OrchestraRuntime::empty(None, orchestra_router::RouterConfig::default()).unwrap();
        let err = rt
            .run_agora(
                AgoraRequest::new("   ", PathBuf::from(".")),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, RuntimeError::Agora(AgoraError::EmptyProposal)));

        let mut req = AgoraRequest::new("Propuesta válida", PathBuf::from("."));
        req.rounds = 0;
        let err = rt.run_agora(req, CancellationToken::new()).await.unwrap_err();
        assert!(matches!(
            err,
            RuntimeError::Agora(AgoraError::InvalidRounds(0))
        ));
    }
}
