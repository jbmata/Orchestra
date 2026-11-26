//! Deterministic weighted-score router and LinUCB Contextual Multi-Armed Bandit router
//! with model-to-provider resolution, timed rate-limit cooldown recovery, and TOML persistence.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use orchestra_agent_api::{AgentCapabilities, AuthStatus, CliAvailability, TaskKind};
use orchestra_events::AgentKind;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use thiserror::Error;
use uuid::Uuid;

/// Errors returned when routing cannot select an eligible agent.
#[derive(Debug, Error)]
pub enum RouterError {
    #[error("no eligible agent available for task ({0} candidates rejected)")]
    NoEligibleAgent(usize),

    #[error(
        "requested model '{model}' could not be unambiguously matched to any registered provider; specify an explicit agent"
    )]
    AmbiguousModel { model: String },

    #[error("failed to parse router configuration: {0}")]
    ConfigParse(#[from] toml::de::Error),

    #[error("failed to serialize router configuration: {0}")]
    ConfigSerialize(#[from] toml::ser::Error),

    #[error("router persistence I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Configurable weights for deterministic scoring criteria.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoutingWeights {
    pub capability: f64,
    pub task_affinity: f64,
    pub performance: f64,
    pub latency: f64,
    pub quota: f64,
    pub session_context: f64,
    pub user_preference: f64,
}

impl Default for RoutingWeights {
    fn default() -> Self {
        Self {
            capability: 0.20,
            task_affinity: 0.20,
            performance: 0.20,
            latency: 0.10,
            quota: 0.10,
            session_context: 0.10,
            user_preference: 0.10,
        }
    }
}

/// Configurable and empirically updatable performance profile for one agent.
///
/// Profiles start provider-neutral (`0.5` priors) and adapt via `record_outcome`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentProfile {
    pub agent: AgentKind,
    #[serde(default)]
    pub task_affinities: HashMap<TaskKind, f64>,
    #[serde(default)]
    pub success_count: u64,
    #[serde(default)]
    pub failure_count: u64,
    #[serde(default = "default_latency_ms")]
    pub avg_latency_ms: f64,
    /// Estimated quota availability in `[0.0, 1.0]` (1.0 = healthy, 0.0 = temporarily exhausted).
    #[serde(default = "default_quota_health")]
    pub quota_health: f64,
    #[serde(default)]
    pub consecutive_rate_limits: u32,
    /// When set and in the future, the agent is in temporary cooldown after rate limiting.
    /// Once expired, the agent automatically recovers into a half-open probe state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
}

fn default_latency_ms() -> f64 {
    10_000.0
}

fn default_quota_health() -> f64 {
    1.0
}

const DEFAULT_BASE_COOLDOWN_SECS: i64 = 60;
const MAX_COOLDOWN_SECS: i64 = 900;
const HALF_OPEN_RECOVERY_QUOTA: f64 = 0.35;

impl AgentProfile {
    /// Create a strictly provider-neutral profile with uniform priors.
    pub fn neutral(agent: AgentKind) -> Self {
        Self {
            agent,
            task_affinities: HashMap::new(),
            success_count: 0,
            failure_count: 0,
            avg_latency_ms: default_latency_ms(),
            quota_health: default_quota_health(),
            consecutive_rate_limits: 0,
            cooldown_until: None,
            default_model: None,
        }
    }

    pub fn affinity_for(&self, task_kind: TaskKind) -> f64 {
        self.task_affinities
            .get(&task_kind)
            .copied()
            .unwrap_or(0.5)
            .clamp(0.0, 1.0)
    }

    /// Smoothed empirical success rate (Beta(1, 1) prior -> 0.5 when unobserved).
    pub fn empirical_success_rate(&self) -> f64 {
        let total = self.success_count + self.failure_count;
        (self.success_count as f64 + 1.0) / (total as f64 + 2.0)
    }

    /// Effective quota health at `now`, allowing automatic half-open recovery once cooldown expires.
    pub fn effective_quota_health(&self, now: DateTime<Utc>) -> Result<f64, String> {
        if let Some(until) = self.cooldown_until {
            if now < until {
                let remaining = (until - now).num_seconds().max(1);
                return Err(format!(
                    "rate-limited; temporary cooldown active for {remaining}s (until {})",
                    until.to_rfc3339()
                ));
            }
            // Cooldown expired -> allow a half-open recovery attempt.
            return Ok(self.quota_health.max(HALF_OPEN_RECOVERY_QUOTA));
        }

        if self.quota_health <= 0.0 {
            // Backward compatibility with legacy profiles lacking `cooldown_until`.
            return Ok(HALF_OPEN_RECOVERY_QUOTA);
        }
        Ok(self.quota_health.clamp(0.0, 1.0))
    }

    /// Update the profile after an actual task execution using `base_cooldown_secs`.
    pub fn record_outcome_at(
        &mut self,
        task_kind: TaskKind,
        success: bool,
        latency_ms: u64,
        rate_limited: bool,
        now: DateTime<Utc>,
        base_cooldown_secs: i64,
    ) {
        if success {
            self.success_count += 1;
            self.consecutive_rate_limits = 0;
            self.cooldown_until = None;
            self.quota_health = (self.quota_health + 0.25).min(1.0);
        } else {
            self.failure_count += 1;
        }

        if rate_limited {
            self.consecutive_rate_limits = self.consecutive_rate_limits.saturating_add(1);
            let exp_mult = 1_i64 << (self.consecutive_rate_limits.saturating_sub(1).min(4));
            let cooldown_secs = (base_cooldown_secs.max(1) * exp_mult).min(MAX_COOLDOWN_SECS);
            self.cooldown_until = Some(now + ChronoDuration::seconds(cooldown_secs));
            self.quota_health = (self.quota_health - 0.5).max(0.0);
        }

        let sample = latency_ms.max(1) as f64;
        self.avg_latency_ms = 0.7 * self.avg_latency_ms + 0.3 * sample;

        let current = self.affinity_for(task_kind);
        let target = if success { 1.0 } else { 0.0 };
        let updated = (current * 0.85 + target * 0.15).clamp(0.05, 0.95);
        self.task_affinities.insert(task_kind, updated);
    }

    pub fn record_outcome(
        &mut self,
        task_kind: TaskKind,
        success: bool,
        latency_ms: u64,
        rate_limited: bool,
    ) {
        self.record_outcome_at(
            task_kind,
            success,
            latency_ms,
            rate_limited,
            Utc::now(),
            DEFAULT_BASE_COOLDOWN_SECS,
        );
    }
}

/// Full serializable configuration for `WeightedDeterministicRouter`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouterConfig {
    #[serde(default)]
    pub weights: RoutingWeights,
    #[serde(default)]
    pub profiles: Vec<AgentProfile>,
    /// Score multiplier applied when an agent's auth status is `Unknown`.
    #[serde(default = "default_unknown_auth_factor")]
    pub unknown_auth_factor: f64,
    /// Base cooldown duration (seconds) applied after a rate-limit failure.
    #[serde(default = "default_base_cooldown_secs")]
    pub base_cooldown_secs: i64,
}

fn default_unknown_auth_factor() -> f64 {
    0.85
}

fn default_base_cooldown_secs() -> i64 {
    DEFAULT_BASE_COOLDOWN_SECS
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            weights: RoutingWeights::default(),
            profiles: vec![
                AgentProfile::neutral(AgentKind::Codex),
                AgentProfile::neutral(AgentKind::Claude),
                AgentProfile::neutral(AgentKind::Antigravity),
            ],
            unknown_auth_factor: default_unknown_auth_factor(),
            base_cooldown_secs: default_base_cooldown_secs(),
        }
    }
}

/// Live snapshot of a candidate agent supplied to the router.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCandidate {
    pub agent: AgentKind,
    pub availability: CliAvailability,
    pub auth: AuthStatus,
    pub capabilities: AgentCapabilities,
    pub has_active_session: bool,
}

/// Constraints and context describing the task to be routed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingRequest {
    pub task_kind: TaskKind,
    pub preferred_agent: Option<AgentKind>,
    pub preferred_model: Option<String>,
    /// Agents explicitly excluded (e.g. failed or rate-limited on prior DAG attempts).
    pub excluded_agents: Vec<AgentKind>,
    pub require_streaming_deltas: bool,
    pub require_session_resume: bool,
    pub require_tool_use: bool,
    pub require_file_editing: bool,
    pub require_native_sandbox: bool,
    pub allow_unknown_auth: bool,
}

impl RoutingRequest {
    pub fn for_task(task_kind: TaskKind) -> Self {
        Self {
            task_kind,
            preferred_agent: None,
            preferred_model: None,
            excluded_agents: Vec::new(),
            require_streaming_deltas: false,
            require_session_resume: false,
            require_tool_use: false,
            require_file_editing: false,
            require_native_sandbox: false,
            allow_unknown_auth: true,
        }
    }
}

/// Per-criterion score breakdown for full auditability.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoreBreakdown {
    pub capability: f64,
    pub task_affinity: f64,
    pub performance: f64,
    pub latency: f64,
    pub quota: f64,
    pub session_context: f64,
    pub user_preference: f64,
    pub auth_factor: f64,
    pub total: f64,
}

/// Ranked candidate evaluated by the router.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateScore {
    pub agent: AgentKind,
    pub breakdown: ScoreBreakdown,
}

/// Candidate filtered out before scoring with explicit reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectedCandidate {
    pub agent: AgentKind,
    pub reason: String,
}

/// Traceable decision returned by an `AgentSelector`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoutingDecision {
    pub selected: AgentKind,
    pub selected_score: f64,
    pub ranked: Vec<CandidateScore>,
    pub rejected: Vec<RejectedCandidate>,
}

/// Abstraction for agent selection policies (weighted deterministic or LinUCB bandit).
pub trait AgentSelector: Send + Sync {
    fn select(
        &self,
        request: &RoutingRequest,
        candidates: &[AgentCandidate],
    ) -> Result<RoutingDecision, RouterError>;

    fn record_outcome(
        &mut self,
        agent: &AgentKind,
        task_kind: TaskKind,
        success: bool,
        latency_ms: u64,
        rate_limited: bool,
    );

    /// Optional TOML snapshot for persisting learned router profiles across CLI invocations.
    fn snapshot_toml(&self) -> Option<String> {
        None
    }
}

/// Resolve which provider owns `model` based on candidate `known_models` and canonical model prefixes.
pub fn resolve_model_provider(model: &str, candidates: &[AgentCandidate]) -> Option<AgentKind> {
    let norm = model.trim().to_ascii_lowercase();
    if norm.is_empty() {
        return None;
    }

    // 1. Exact match in a single candidate's declared `known_models`.
    let matching: Vec<&AgentKind> = candidates
        .iter()
        .filter(|c| {
            c.capabilities
                .known_models
                .iter()
                .any(|known| known.eq_ignore_ascii_case(&norm))
        })
        .map(|c| &c.agent)
        .collect();
    if matching.len() == 1 {
        return Some(matching[0].clone());
    }

    // 2. Canonical provider model families.
    if norm.starts_with("claude-") || norm.starts_with("claude_") || norm == "claude" {
        return Some(AgentKind::Claude);
    }
    // Gemini models run through Antigravity: Gemini CLI is no longer one of the app's providers.
    if norm.starts_with("gemini-") || norm.starts_with("gemini_") || norm == "gemini" {
        return Some(AgentKind::Antigravity);
    }
    if norm.starts_with("gpt-")
        || norm.starts_with("o1")
        || norm.starts_with("o3")
        || norm.starts_with("o4")
        || norm.contains("codex")
    {
        return Some(AgentKind::Codex);
    }

    None
}

/// Deterministic weighted-score router with configurable, persistent profiles and cooldown recovery.
#[derive(Debug, Clone)]
pub struct WeightedDeterministicRouter {
    weights: RoutingWeights,
    profiles: HashMap<AgentKind, AgentProfile>,
    unknown_auth_factor: f64,
    base_cooldown_secs: i64,
}

impl WeightedDeterministicRouter {
    pub fn new(config: RouterConfig) -> Self {
        let mut profiles = HashMap::new();
        for profile in config.profiles {
            profiles.insert(profile.agent.clone(), profile);
        }
        Self {
            weights: config.weights,
            profiles,
            unknown_auth_factor: config.unknown_auth_factor.clamp(0.1, 1.0),
            base_cooldown_secs: config.base_cooldown_secs.max(1),
        }
    }

    pub fn from_toml_str(content: &str) -> Result<Self, RouterError> {
        let config: RouterConfig = toml::from_str(content)?;
        Ok(Self::new(config))
    }

    pub fn load_from_path(path: &Path) -> Result<Self, RouterError> {
        let raw = fs::read_to_string(path)?;
        Self::from_toml_str(&raw)
    }

    pub fn save_to_path(&self, path: &Path) -> Result<(), RouterError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let toml_text = self.to_toml_string()?;
        atomic_write_toml(path, toml_text.as_bytes())
    }

    pub fn to_config(&self) -> RouterConfig {
        let mut profiles: Vec<AgentProfile> = self.profiles.values().cloned().collect();
        profiles.sort_by_key(|a| a.agent.clone());
        RouterConfig {
            weights: self.weights.clone(),
            profiles,
            unknown_auth_factor: self.unknown_auth_factor,
            base_cooldown_secs: self.base_cooldown_secs,
        }
    }

    pub fn to_toml_string(&self) -> Result<String, RouterError> {
        Ok(toml::to_string_pretty(&self.to_config())?)
    }

    pub fn profile(&self, agent: &AgentKind) -> AgentProfile {
        self.profiles
            .get(agent)
            .cloned()
            .unwrap_or_else(|| AgentProfile::neutral(agent.clone()))
    }

    pub fn upsert_profile(&mut self, profile: AgentProfile) {
        self.profiles.insert(profile.agent.clone(), profile);
    }

    /// Evaluate routing at an explicit timestamp `now` (enables deterministic cooldown tests).
    pub fn select_at(
        &self,
        request: &RoutingRequest,
        candidates: &[AgentCandidate],
        now: DateTime<Utc>,
    ) -> Result<RoutingDecision, RouterError> {
        let required_model_provider = if let Some(model) = &request.preferred_model {
            match resolve_model_provider(model, candidates) {
                Some(provider) => Some(provider),
                None if request.preferred_agent.is_some() => request.preferred_agent.clone(),
                None => {
                    return Err(RouterError::AmbiguousModel {
                        model: model.clone(),
                    });
                }
            }
        } else {
            None
        };

        let mut ranked = Vec::new();
        let mut rejected = Vec::new();

        let weight_sum = (self.weights.capability
            + self.weights.task_affinity
            + self.weights.performance
            + self.weights.latency
            + self.weights.quota
            + self.weights.session_context
            + self.weights.user_preference)
            .max(f64::EPSILON);

        for candidate in candidates {
            let profile = self.profile(&candidate.agent);
            let (auth_factor, effective_quota) = match self.evaluate_eligibility(
                request,
                candidate,
                &profile,
                required_model_provider.as_ref(),
                now,
            ) {
                Ok(vals) => vals,
                Err(reason) => {
                    rejected.push(RejectedCandidate {
                        agent: candidate.agent.clone(),
                        reason,
                    });
                    continue;
                }
            };

            let capability = Self::score_capabilities(request, &candidate.capabilities);
            let task_affinity = profile.affinity_for(request.task_kind);
            let performance = profile.empirical_success_rate();
            let latency = Self::score_latency(profile.avg_latency_ms);
            let quota = effective_quota;
            let session_context = if candidate.has_active_session {
                1.0
            } else {
                0.5
            };
            let user_preference = match &request.preferred_agent {
                Some(pref) if pref == &candidate.agent => 1.0,
                Some(_) => 0.0,
                None => 0.5,
            };

            let raw_weighted = (self.weights.capability * capability
                + self.weights.task_affinity * task_affinity
                + self.weights.performance * performance
                + self.weights.latency * latency
                + self.weights.quota * quota
                + self.weights.session_context * session_context
                + self.weights.user_preference * user_preference)
                / weight_sum;

            let total = (raw_weighted * auth_factor).clamp(0.0, 1.0);

            ranked.push(CandidateScore {
                agent: candidate.agent.clone(),
                breakdown: ScoreBreakdown {
                    capability,
                    task_affinity,
                    performance,
                    latency,
                    quota,
                    session_context,
                    user_preference,
                    auth_factor,
                    total,
                },
            });
        }

        ranked.sort_by(|a, b| {
            b.breakdown
                .total
                .total_cmp(&a.breakdown.total)
                .then_with(|| a.agent.cmp(&b.agent))
        });

        let winner = ranked
            .first()
            .ok_or(RouterError::NoEligibleAgent(rejected.len()))?;

        Ok(RoutingDecision {
            selected: winner.agent.clone(),
            selected_score: winner.breakdown.total,
            ranked,
            rejected,
        })
    }

    pub fn record_outcome_at(
        &mut self,
        agent: &AgentKind,
        task_kind: TaskKind,
        success: bool,
        latency_ms: u64,
        rate_limited: bool,
        now: DateTime<Utc>,
    ) {
        let base_cd = self.base_cooldown_secs;
        let entry = self
            .profiles
            .entry(agent.clone())
            .or_insert_with(|| AgentProfile::neutral(agent.clone()));
        entry.record_outcome_at(task_kind, success, latency_ms, rate_limited, now, base_cd);
    }

    fn evaluate_eligibility(
        &self,
        request: &RoutingRequest,
        candidate: &AgentCandidate,
        profile: &AgentProfile,
        required_model_provider: Option<&AgentKind>,
        now: DateTime<Utc>,
    ) -> Result<(f64, f64), String> {
        if let Some(expected_provider) = required_model_provider
            && &candidate.agent != expected_provider
        {
            return Err(format!(
                "incompatible with requested model '{}' (requires provider '{}')",
                request.preferred_model.as_deref().unwrap_or(""),
                expected_provider
            ));
        }

        if request.excluded_agents.contains(&candidate.agent) {
            return Err("excluded for task reassignment after prior failure".to_string());
        }
        if !candidate.availability.installed {
            return Err("CLI executable is not installed".to_string());
        }

        let auth_factor = match &candidate.auth {
            AuthStatus::Authenticated { .. } => 1.0,
            AuthStatus::Unauthenticated { reason } => {
                let detail = reason.as_deref().unwrap_or("login required");
                return Err(format!("not authenticated ({detail})"));
            }
            AuthStatus::Unknown { reason } => {
                if request.allow_unknown_auth {
                    self.unknown_auth_factor
                } else {
                    return Err(format!("auth status unknown ({reason})"));
                }
            }
        };

        if request.require_streaming_deltas && !candidate.capabilities.streaming_deltas {
            return Err("does not support incremental streaming deltas".to_string());
        }
        if request.require_session_resume && !candidate.capabilities.session_resume {
            return Err("does not support session resume".to_string());
        }
        if request.require_tool_use && !candidate.capabilities.tool_use {
            return Err("does not support tool use".to_string());
        }
        if request.require_file_editing && !candidate.capabilities.file_editing {
            return Err("does not support file editing".to_string());
        }
        if request.require_native_sandbox && !candidate.capabilities.native_sandbox {
            return Err("does not guarantee native OS sandboxing on this platform".to_string());
        }

        let effective_quota = profile.effective_quota_health(now)?;
        Ok((auth_factor, effective_quota))
    }

    fn score_capabilities(request: &RoutingRequest, caps: &AgentCapabilities) -> f64 {
        let mut points = 0.0;
        let mut max_points = 0.0;

        let checks = [
            (caps.streaming_deltas, 1.0),
            (caps.session_resume, 1.0),
            (caps.tool_use, 1.0),
            (caps.file_editing, 1.0),
            (caps.mcp_support, 0.5),
            (caps.native_sandbox, 0.5),
        ];
        for (supported, weight) in checks {
            max_points += weight;
            if supported {
                points += weight;
            }
        }

        if let Some(model) = &request.preferred_model {
            max_points += 1.0;
            if caps
                .known_models
                .iter()
                .any(|known| known.eq_ignore_ascii_case(model))
            {
                points += 1.0;
            }
        }

        if max_points > 0.0 {
            points / max_points
        } else {
            0.5
        }
    }

    fn score_latency(avg_latency_ms: f64) -> f64 {
        let normalized = 10_000.0 / (10_000.0 + avg_latency_ms.max(0.0));
        normalized.clamp(0.0, 1.0)
    }
}

impl Default for WeightedDeterministicRouter {
    fn default() -> Self {
        Self::new(RouterConfig::default())
    }
}

impl AgentSelector for WeightedDeterministicRouter {
    fn select(
        &self,
        request: &RoutingRequest,
        candidates: &[AgentCandidate],
    ) -> Result<RoutingDecision, RouterError> {
        self.select_at(request, candidates, Utc::now())
    }

    fn record_outcome(
        &mut self,
        agent: &AgentKind,
        task_kind: TaskKind,
        success: bool,
        latency_ms: u64,
        rate_limited: bool,
    ) {
        self.record_outcome_at(agent, task_kind, success, latency_ms, rate_limited, Utc::now());
    }

    fn snapshot_toml(&self) -> Option<String> {
        self.to_toml_string().ok()
    }
}

/// Contextual Multi-Armed Bandit router (diagonal LinUCB) implementing `AgentSelector`.
#[derive(Debug, Clone)]
pub struct LinUcbBanditRouter {
    alpha: f64,
    unknown_auth_factor: f64,
    base_cooldown_secs: i64,
    arms: HashMap<AgentKind, BanditArmState>,
}

const BANDIT_DIM: usize = 10; // bias + 9 TaskKind slots

#[derive(Debug, Clone)]
struct BanditArmState {
    a_diag: [f64; BANDIT_DIM],
    b: [f64; BANDIT_DIM],
    quota_health: f64,
    consecutive_rate_limits: u32,
    cooldown_until: Option<DateTime<Utc>>,
    avg_latency_ms: f64,
}

impl Default for BanditArmState {
    fn default() -> Self {
        Self {
            a_diag: [1.0; BANDIT_DIM],
            b: [0.0; BANDIT_DIM],
            quota_health: 1.0,
            consecutive_rate_limits: 0,
            cooldown_until: None,
            avg_latency_ms: default_latency_ms(),
        }
    }
}

impl LinUcbBanditRouter {
    pub fn new(alpha: f64) -> Self {
        Self {
            alpha: alpha.max(0.05),
            unknown_auth_factor: default_unknown_auth_factor(),
            base_cooldown_secs: DEFAULT_BASE_COOLDOWN_SECS,
            arms: HashMap::new(),
        }
    }

    fn context_vector(task_kind: TaskKind) -> [f64; BANDIT_DIM] {
        let mut x = [0.0; BANDIT_DIM];
        x[0] = 1.0;
        let slot = match task_kind {
            TaskKind::Coding => 1,
            TaskKind::Debugging => 2,
            TaskKind::Refactoring => 3,
            TaskKind::CodeReview => 4,
            TaskKind::Architecture => 5,
            TaskKind::Documentation => 6,
            TaskKind::Research => 7,
            TaskKind::Testing => 8,
            TaskKind::General => 9,
        };
        x[slot] = 1.0;
        x
    }

    fn ucb_score(&self, arm: &BanditArmState, x: &[f64; BANDIT_DIM]) -> f64 {
        let mut mean = 0.0;
        let mut variance = 0.0;
        for (i, &xi) in x.iter().enumerate() {
            let inv_a = 1.0 / arm.a_diag[i].max(1e-6);
            let theta_i = inv_a * arm.b[i];
            mean += theta_i * xi;
            variance += xi * xi * inv_a;
        }
        (mean + self.alpha * variance.sqrt()).clamp(0.0, 2.0) / 2.0
    }
}

impl Default for LinUcbBanditRouter {
    fn default() -> Self {
        Self::new(0.4)
    }
}

impl AgentSelector for LinUcbBanditRouter {
    fn select(
        &self,
        request: &RoutingRequest,
        candidates: &[AgentCandidate],
    ) -> Result<RoutingDecision, RouterError> {
        let required_model_provider = if let Some(model) = &request.preferred_model {
            match resolve_model_provider(model, candidates) {
                Some(provider) => Some(provider),
                None if request.preferred_agent.is_some() => request.preferred_agent.clone(),
                None => {
                    return Err(RouterError::AmbiguousModel {
                        model: model.clone(),
                    });
                }
            }
        } else {
            None
        };

        let now = Utc::now();
        let x = Self::context_vector(request.task_kind);
        let mut ranked = Vec::new();
        let mut rejected = Vec::new();

        for candidate in candidates {
            if let Some(expected) = &required_model_provider
                && &candidate.agent != expected
            {
                rejected.push(RejectedCandidate {
                    agent: candidate.agent.clone(),
                    reason: format!("incompatible with requested model (requires '{expected}')"),
                });
                continue;
            }
            if request.excluded_agents.contains(&candidate.agent) {
                rejected.push(RejectedCandidate {
                    agent: candidate.agent.clone(),
                    reason: "excluded after prior failure".to_string(),
                });
                continue;
            }
            if !candidate.availability.installed {
                rejected.push(RejectedCandidate {
                    agent: candidate.agent.clone(),
                    reason: "CLI executable is not installed".to_string(),
                });
                continue;
            }
            if request.require_native_sandbox && !candidate.capabilities.native_sandbox {
                rejected.push(RejectedCandidate {
                    agent: candidate.agent.clone(),
                    reason: "does not guarantee native OS sandboxing on this platform".to_string(),
                });
                continue;
            }
            let auth_factor = match &candidate.auth {
                AuthStatus::Authenticated { .. } => 1.0,
                AuthStatus::Unauthenticated { reason } => {
                    rejected.push(RejectedCandidate {
                        agent: candidate.agent.clone(),
                        reason: format!(
                            "not authenticated ({})",
                            reason.as_deref().unwrap_or("login required")
                        ),
                    });
                    continue;
                }
                AuthStatus::Unknown { reason } => {
                    if request.allow_unknown_auth {
                        self.unknown_auth_factor
                    } else {
                        rejected.push(RejectedCandidate {
                            agent: candidate.agent.clone(),
                            reason: format!("auth status unknown ({reason})"),
                        });
                        continue;
                    }
                }
            };

            let arm = self
                .arms
                .get(&candidate.agent)
                .cloned()
                .unwrap_or_default();
            let effective_quota = if let Some(until) = arm.cooldown_until {
                if now < until {
                    rejected.push(RejectedCandidate {
                        agent: candidate.agent.clone(),
                        reason: format!("rate-limited until {}", until.to_rfc3339()),
                    });
                    continue;
                }
                arm.quota_health.max(HALF_OPEN_RECOVERY_QUOTA)
            } else {
                arm.quota_health.max(HALF_OPEN_RECOVERY_QUOTA)
            };

            let bandit_val = self.ucb_score(&arm, &x);
            let cap =
                WeightedDeterministicRouter::score_capabilities(request, &candidate.capabilities);
            let lat = WeightedDeterministicRouter::score_latency(arm.avg_latency_ms);
            let pref = match &request.preferred_agent {
                Some(p) if p == &candidate.agent => 1.0,
                Some(_) => 0.0,
                None => 0.5,
            };
            let ctx = if candidate.has_active_session { 1.0 } else { 0.5 };
            let total = ((0.65 * bandit_val + 0.15 * cap + 0.10 * pref + 0.10 * ctx)
                * effective_quota
                * auth_factor)
                .clamp(0.0, 1.0);

            ranked.push(CandidateScore {
                agent: candidate.agent.clone(),
                breakdown: ScoreBreakdown {
                    capability: cap,
                    task_affinity: bandit_val,
                    performance: bandit_val,
                    latency: lat,
                    quota: effective_quota,
                    session_context: ctx,
                    user_preference: pref,
                    auth_factor,
                    total,
                },
            });
        }

        ranked.sort_by(|a, b| {
            b.breakdown
                .total
                .total_cmp(&a.breakdown.total)
                .then_with(|| a.agent.cmp(&b.agent))
        });

        let winner = ranked
            .first()
            .ok_or(RouterError::NoEligibleAgent(rejected.len()))?;

        Ok(RoutingDecision {
            selected: winner.agent.clone(),
            selected_score: winner.breakdown.total,
            ranked,
            rejected,
        })
    }

    fn record_outcome(
        &mut self,
        agent: &AgentKind,
        task_kind: TaskKind,
        success: bool,
        latency_ms: u64,
        rate_limited: bool,
    ) {
        let now = Utc::now();
        let x = Self::context_vector(task_kind);
        let arm = self.arms.entry(agent.clone()).or_default();

        let latency_score = WeightedDeterministicRouter::score_latency(latency_ms as f64);
        let reward = if success {
            0.8 + 0.2 * latency_score
        } else {
            0.0
        };

        for (i, &xi) in x.iter().enumerate() {
            arm.a_diag[i] += xi * xi;
            arm.b[i] += reward * xi;
        }
        arm.avg_latency_ms = 0.7 * arm.avg_latency_ms + 0.3 * latency_ms.max(1) as f64;
        if rate_limited {
            arm.consecutive_rate_limits = arm.consecutive_rate_limits.saturating_add(1);
            let mult = 1_i64 << (arm.consecutive_rate_limits.saturating_sub(1).min(4));
            let secs = (self.base_cooldown_secs.max(1) * mult).min(MAX_COOLDOWN_SECS);
            arm.cooldown_until = Some(now + ChronoDuration::seconds(secs));
            arm.quota_health = (arm.quota_health - 0.5).max(0.0);
        } else if success {
            arm.consecutive_rate_limits = 0;
            arm.cooldown_until = None;
            arm.quota_health = (arm.quota_health + 0.25).min(1.0);
        }
    }
}

fn atomic_write_toml(target: &Path, bytes: &[u8]) -> Result<(), RouterError> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let tmp = parent.join(format!(".router.tmp.{}", Uuid::new_v4().simple()));
    {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(RouterError::Io(err));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tempfile::tempdir;

    fn make_candidate(agent: AgentKind, installed: bool, auth: AuthStatus) -> AgentCandidate {
        let known_models = match &agent {
            AgentKind::Codex => vec!["gpt-5.3-codex".to_string()],
            AgentKind::Claude => vec!["claude-sonnet-4-5".to_string()],
            AgentKind::Gemini => vec!["gemini-2.5-pro".to_string()],
            AgentKind::Antigravity | AgentKind::Custom(_) => vec![],
        };
        AgentCandidate {
            agent,
            availability: CliAvailability {
                installed,
                binary_path: installed.then(|| PathBuf::from("/usr/bin/agent")),
                version: installed.then(|| "1.0.0".to_string()),
                details: None,
            },
            auth,
            capabilities: AgentCapabilities {
                streaming_deltas: true,
                session_resume: true,
                tool_use: true,
                file_editing: true,
                mcp_support: true,
                native_sandbox: true,
                auth_check_supported: true,
                known_models,
            },
            has_active_session: false,
        }
    }

    #[test]
    fn filters_missing_and_unauthenticated_candidates() {
        let router = WeightedDeterministicRouter::default();
        let candidates = vec![
            make_candidate(
                AgentKind::Codex,
                false,
                AuthStatus::Unauthenticated { reason: None },
            ),
            make_candidate(
                AgentKind::Claude,
                true,
                AuthStatus::Unauthenticated {
                    reason: Some("not logged in".to_string()),
                },
            ),
            make_candidate(
                AgentKind::Gemini,
                true,
                AuthStatus::Authenticated {
                    method: Some("google".to_string()),
                    account: None,
                },
            ),
        ];

        let decision = router
            .select(&RoutingRequest::for_task(TaskKind::Coding), &candidates)
            .expect("gemini should be selected");
        assert_eq!(decision.selected, AgentKind::Gemini);
        assert_eq!(decision.rejected.len(), 2);
    }

    #[test]
    fn enforces_model_to_provider_resolution_and_rejects_ambiguous_models() {
        let router = WeightedDeterministicRouter::default();
        let candidates = vec![
            make_candidate(
                AgentKind::Claude,
                true,
                AuthStatus::Authenticated {
                    method: None,
                    account: None,
                },
            ),
            make_candidate(
                AgentKind::Gemini,
                true,
                AuthStatus::Unknown {
                    reason: "no auth probe".to_string(),
                },
            ),
        ];

        // Even though Claude has higher auth_factor (1.0 vs 0.85), requesting gemini-2.5-pro MUST pick Gemini.
        let mut req = RoutingRequest::for_task(TaskKind::Coding);
        req.preferred_model = Some("gemini-2.5-pro".to_string());
        let decision = router.select(&req, &candidates).unwrap();
        assert_eq!(decision.selected, AgentKind::Gemini);

        // Unknown model without explicit agent must return AmbiguousModel.
        let mut ambig = RoutingRequest::for_task(TaskKind::Coding);
        ambig.preferred_model = Some("mystery-model-x".to_string());
        let err = router.select(&ambig, &candidates).unwrap_err();
        assert!(matches!(err, RouterError::AmbiguousModel { .. }));
    }

    #[test]
    fn gemini_models_route_to_antigravity() {
        let router = WeightedDeterministicRouter::default();
        let authenticated = AuthStatus::Authenticated {
            method: None,
            account: None,
        };
        let candidates = vec![
            make_candidate(AgentKind::Codex, true, authenticated.clone()),
            make_candidate(AgentKind::Antigravity, true, authenticated),
        ];
        let mut req = RoutingRequest::for_task(TaskKind::Coding);
        req.preferred_model = Some("gemini-3-pro".to_string());
        let decision = router.select(&req, &candidates).unwrap();
        assert_eq!(decision.selected, AgentKind::Antigravity);
    }

    #[test]
    fn rate_limit_cooldown_blocks_temporarily_then_recovers_automatically() {
        let mut router = WeightedDeterministicRouter::default();
        let candidate = make_candidate(
            AgentKind::Codex,
            true,
            AuthStatus::Authenticated {
                method: None,
                account: None,
            },
        );
        let t0 = Utc::now();

        // Two consecutive rate limits drop quota_health to 0.0 and set a timed cooldown.
        router.record_outcome_at(&AgentKind::Codex, TaskKind::Coding, false, 100, true, t0);
        router.record_outcome_at(&AgentKind::Codex, TaskKind::Coding, false, 100, true, t0);

        // Immediately -> blocked by cooldown.
        assert!(
            router
                .select_at(
                    &RoutingRequest::for_task(TaskKind::Coding),
                    std::slice::from_ref(&candidate),
                    t0 + ChronoDuration::seconds(10)
                )
                .is_err()
        );

        // After cooldown expires -> automatically eligible for half-open recovery!
        let recovered = router
            .select_at(
                &RoutingRequest::for_task(TaskKind::Coding),
                &[candidate],
                t0 + ChronoDuration::seconds(300),
            )
            .expect("provider recovers automatically once cooldown expires");
        assert_eq!(recovered.selected, AgentKind::Codex);
    }

    #[test]
    fn updates_routing_empirically_and_persists_to_disk() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("router_profiles.toml");

        let mut router = WeightedDeterministicRouter::default();
        router.record_outcome(&AgentKind::Claude, TaskKind::Debugging, true, 1200, false);
        router.record_outcome(&AgentKind::Codex, TaskKind::Debugging, false, 15000, true);
        router.save_to_path(&path).unwrap();

        let loaded = WeightedDeterministicRouter::load_from_path(&path).unwrap();
        assert_eq!(loaded.profile(&AgentKind::Claude).success_count, 1);
        assert_eq!(loaded.profile(&AgentKind::Codex).failure_count, 1);
    }

    #[test]
    fn linucb_bandit_adapts_by_task_context_and_respects_exclusions() {
        let mut bandit = LinUcbBanditRouter::new(0.25);
        let candidates = vec![
            make_candidate(
                AgentKind::Codex,
                true,
                AuthStatus::Authenticated {
                    method: None,
                    account: None,
                },
            ),
            make_candidate(
                AgentKind::Claude,
                true,
                AuthStatus::Authenticated {
                    method: None,
                    account: None,
                },
            ),
        ];

        for _ in 0..4 {
            bandit.record_outcome(&AgentKind::Claude, TaskKind::CodeReview, true, 900, false);
            bandit.record_outcome(&AgentKind::Codex, TaskKind::CodeReview, false, 4000, false);
        }

        let review_req = RoutingRequest::for_task(TaskKind::CodeReview);
        let decision = bandit.select(&review_req, &candidates).unwrap();
        assert_eq!(decision.selected, AgentKind::Claude);

        let mut excluded_req = review_req;
        excluded_req.excluded_agents = vec![AgentKind::Claude];
        let reassigned = bandit.select(&excluded_req, &candidates).unwrap();
        assert_eq!(reassigned.selected, AgentKind::Codex);
    }
}
