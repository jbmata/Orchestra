//! CLI for Orchestra (Phase 1 + Phase 2: detection, routing, planning, DAG scheduling,
//! Git worktree isolation, deterministic validation, and Codex-style local Markdown memory).

use clap::{Parser, Subcommand};
use orchestra_agent_api::{AuthStatus, SandboxPolicy, TaskKind};
use orchestra_events::{AgentEvent, AgentKind};
use orchestra_memory::{AdHocNoteKind, ConsolidationPlan};
use orchestra_planner::{PlannedTask, TaskPlan, ValidatedPlan, validate_plan};
use orchestra_router::RoutingRequest;
use orchestra_runtime::{
    AgoraProgress, AgoraRequest, AgoraRoundKind, OrchestraRuntime, PlanRunOptions, RunTaskRequest,
    format_agora_report_markdown,
};
use orchestra_sandbox::WorktreeManager;
use orchestra_scheduler::{FailurePolicy, SchedulerConfig, SchedulerEvent};
use orchestra_validator::ValidationPipeline;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

#[derive(Debug, Parser)]
#[command(
    name = "orchestra",
    version,
    about = "Local provider-agnostic multi-agent AI orchestrator"
)]
struct Cli {
    /// Directory where Orchestra persists session metadata (defaults to .orchestra/sessions).
    #[arg(long, global = true)]
    storage_dir: Option<PathBuf>,

    /// Use Contextual Multi-Armed Bandit (LinUCB) router instead of weighted deterministic router.
    #[arg(long, global = true)]
    bandit: bool,

    /// Talk to Codex through `codex app-server`: Codex asks before each command and file change,
    /// and Orchestra answers with its policy engine (decisions are written to the audit log).
    #[arg(long, global = true, env = "ORCHESTRA_CODEX_APP_SERVER")]
    codex_app_server: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Detect installed external agent CLIs, versions, auth status, and capabilities.
    Detect {
        #[arg(long)]
        json: bool,
    },

    /// Inspect authentication status or launch the official login flow for an agent.
    Auth {
        agent: Option<String>,
        #[arg(long)]
        login: bool,
    },

    /// Evaluate the active router without executing a task.
    Route {
        #[arg(long, default_value = "general")]
        task: String,
        #[arg(long)]
        prefer: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        require_deltas: bool,
        #[arg(long)]
        require_os_sandbox: bool,
        #[arg(long)]
        json: bool,
    },

    /// Execute a single task on a chosen or auto-routed agent and stream normalized events.
    Run {
        prompt: String,
        #[arg(long, short = 'a')]
        agent: Option<String>,
        #[arg(long)]
        prefer: Option<String>,
        #[arg(long, default_value = "general")]
        task: String,
        #[arg(long, short = 'm')]
        model: Option<String>,
        /// Reasoning / thinking effort level (low | medium | high | max).
        #[arg(long)]
        effort: Option<String>,
        #[arg(long, default_value = "workspace-write")]
        sandbox: String,
        /// Require real OS-level sandboxing (rejects adapters that cannot guarantee it on this OS).
        #[arg(long)]
        require_os_sandbox: bool,
        #[arg(long)]
        session: Option<Uuid>,
        #[arg(long, short = 'C')]
        cwd: Option<PathBuf>,
        #[arg(long)]
        timeout: Option<u64>,
        #[arg(long)]
        json_events: bool,
    },

    /// Run a multi-agent Ágora debate where all available agents discuss a proposal.
    Agora {
        /// Proposal or topic for all agents to debate.
        proposal: String,
        /// Optional comma-separated list of participating agents (defaults to all available).
        #[arg(long, value_delimiter = ',')]
        agents: Vec<String>,
        /// Number of debate rounds (1 = opening only, 2+ = cross-rebuttal; max 5).
        #[arg(long, default_value_t = 2)]
        rounds: usize,
        /// Optional moderator agent for the final synthesis.
        #[arg(long)]
        moderator: Option<String>,
        /// Skip the final moderator synthesis pass.
        #[arg(long)]
        no_synthesis: bool,
        /// Minimum number of eligible agents required to hold the debate.
        #[arg(long, default_value_t = 2)]
        min_agents: usize,
        #[arg(long, short = 'C')]
        cwd: Option<PathBuf>,
        /// Per-agent turn timeout in seconds.
        #[arg(long, default_value_t = 180)]
        timeout: u64,
        /// Optional path to write the rendered debate report (Markdown, or JSON with --json).
        #[arg(long, short = 'o')]
        out: Option<PathBuf>,
        /// Output structured JSON report instead of Markdown.
        #[arg(long)]
        json: bool,
    },

    /// Delegate structured DAG task planning to an agent and validate the resulting plan.
    Plan {
        request: String,
        #[arg(long, short = 'a')]
        agent: Option<String>,
        #[arg(long, short = 'C')]
        cwd: Option<PathBuf>,
        /// Optional path to write the validated JSON plan.
        #[arg(long, short = 'o')]
        out: Option<PathBuf>,
    },

    /// Execute a validated JSON DAG plan concurrently using the Tokio Task Scheduler.
    RunPlan {
        plan_file: PathBuf,
        #[arg(long, short = 'C')]
        cwd: Option<PathBuf>,
        #[arg(long, default_value_t = 3)]
        concurrency: usize,
        #[arg(long, default_value_t = 1)]
        retries: u32,
        /// Isolate each task in its own detached Git worktree.
        #[arg(long)]
        worktrees: bool,
        /// Cancel all tasks immediately on first permanent failure.
        #[arg(long)]
        fail_fast: bool,
        /// Maximum tasks a single provider works on at the same time.
        #[arg(long)]
        max_per_agent: Option<usize>,
        /// Progress watchdog timeout in seconds (cancels and retries a silent/stalled task).
        #[arg(long)]
        idle_timeout: Option<u64>,
        /// Allow concurrent writers on overlapping `affected_files` (disables atomic file locks).
        #[arg(long)]
        no_resource_locks: bool,
        /// Allow tasks in worktrees to modify files outside their declared `affected_files`.
        #[arg(long)]
        allow_out_of_scope: bool,
        /// Stream live progress as JSON lines (one event per line, then a `plan_report` line).
        #[arg(long)]
        events: bool,
        #[arg(long)]
        json: bool,
    },

    /// Run several independent conversations at the same time. The router picks the best
    /// available agent for each one, with at most `--max-per-agent` per provider.
    Parallel {
        /// Prompts to run, one conversation each.
        prompts: Vec<String>,
        /// File with one prompt per line (blank lines ignored), added to the positional prompts.
        #[arg(long)]
        file: Option<PathBuf>,
        #[arg(long, short = 'C')]
        cwd: Option<PathBuf>,
        #[arg(long, default_value_t = 4)]
        concurrency: usize,
        #[arg(long, default_value_t = 2)]
        max_per_agent: usize,
        #[arg(long, default_value_t = 1)]
        retries: u32,
        /// read-only | workspace-write | full-access | provider-default
        #[arg(long, default_value = "read-only")]
        sandbox: String,
        /// Timeout per conversation in seconds.
        #[arg(long)]
        timeout: Option<u64>,
        /// Progress watchdog timeout in seconds (cancels and retries a silent/stalled conversation).
        #[arg(long)]
        idle_timeout: Option<u64>,
        /// Isolate each conversation in its own detached Git worktree.
        #[arg(long)]
        worktrees: bool,
        /// Stream live progress as JSON lines (one event per line, then a `plan_report` line).
        #[arg(long)]
        events: bool,
        #[arg(long)]
        json: bool,
    },

    /// Run deterministic validation checks (cargo check, cargo test, cargo clippy).
    Validate {
        #[arg(long, short = 'C')]
        cwd: Option<PathBuf>,
        /// Optional rustup toolchain (e.g. stable-x86_64-pc-windows-gnu).
        #[arg(long)]
        toolchain: Option<String>,
        #[arg(long)]
        json: bool,
    },

    /// Manage isolated Git worktrees for concurrent multi-agent tasks.
    Worktree {
        #[command(subcommand)]
        action: WorktreeAction,
    },

    /// Inspect, search, annotate, or consolidate Codex-style local Markdown memory.
    Memory {
        #[command(subcommand)]
        action: MemoryAction,
    },

    /// List persisted Orchestra sessions and their provider bindings.
    Sessions {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum WorktreeAction {
    List {
        #[arg(long, short = 'C')]
        cwd: Option<PathBuf>,
    },
    Create {
        #[arg(long)]
        label: Option<String>,
        #[arg(long)]
        base: Option<String>,
        #[arg(long, short = 'C')]
        cwd: Option<PathBuf>,
    },
    Remove {
        path: PathBuf,
        #[arg(long)]
        force: bool,
        #[arg(long, short = 'C')]
        cwd: Option<PathBuf>,
    },
    /// Apply a worktree's changes (by worktree path or snapshot commit SHA) into the local repo without committing.
    Apply {
        /// Worktree directory path or snapshot commit SHA.
        target: String,
        #[arg(long, short = 'C')]
        cwd: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
enum MemoryAction {
    /// Print current consolidated memory_summary.md (< 10 KB).
    Summary,
    /// List ranked rollout summaries with usage counts.
    List,
    /// Search local Markdown memories by substring.
    Search {
        query: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Add an explicit ad-hoc memory note (remember).
    Remember { text: String },
    /// Add an explicit correction note (supersedes prior claims on consolidation).
    Correct { text: String },
    /// Add an explicit forget request note.
    Forget { text: String },
    /// Run Phase 2 Git-diff check and deterministic consolidation.
    Consolidate,
}

#[tokio::main]
async fn main() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .init();

    let cli = Cli::parse();
    if let Err(err) = run_cli(cli).await {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

async fn run_cli(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    let cwd = std::env::current_dir()?;
    let storage_dir = cli
        .storage_dir
        .unwrap_or_else(|| cwd.join(".orchestra").join("sessions"));
    let mut runtime = OrchestraRuntime::with_default_backends(Some(storage_dir))?;
    if cli.codex_app_server {
        runtime.enable_codex_app_server();
    }
    let runtime = Arc::new(runtime);
    if cli.bandit {
        runtime.enable_bandit_router(0.4).await;
    }

    match cli.command {
        Commands::Detect { json } => {
            let diagnostics = runtime.detect_all().await;
            if json {
                println!("{}", serde_json::to_string_pretty(&diagnostics)?);
            } else {
                println!(
                    "{:<10} {:<11} {:<16} {:<24} BINARY",
                    "AGENT", "INSTALLED", "AUTH", "VERSION"
                );
                for diag in diagnostics {
                    let installed = if diag.availability.installed { "yes" } else { "no" };
                    let auth_str = format_auth_short(&diag.auth);
                    let version = diag.availability.version.as_deref().unwrap_or("-");
                    let bin = diag
                        .availability
                        .binary_path
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "-".to_string());
                    println!(
                        "{:<10} {:<11} {:<16} {:<24} {}",
                        diag.agent.as_str(),
                        installed,
                        auth_str,
                        version,
                        bin
                    );
                }
            }
        }

        Commands::Auth { agent, login } => {
            if login {
                let Some(agent_str) = agent else {
                    return Err("specify an agent (codex, claude, antigravity) with --login".into());
                };
                let kind: AgentKind = agent_str.parse()?;
                let instr = runtime.login_instruction(&kind)?;
                eprintln!("Launching official login command: {}", instr.full_command());
                let status = Command::new(&instr.command).args(&instr.args).status()?;
                if !status.success() {
                    return Err(format!(
                        "official login command exited with status {:?}",
                        status.code()
                    )
                    .into());
                }
            } else {
                let filter_kind: Option<AgentKind> = match agent {
                    Some(a) => Some(a.parse()?),
                    None => None,
                };
                for diag in runtime.detect_all().await {
                    if let Some(target) = &filter_kind
                        && &diag.agent != target
                    {
                        continue;
                    }
                    println!("[{}] {}", diag.agent, diag.display_name);
                    println!(
                        "  installed: {}",
                        if diag.availability.installed {
                            "yes"
                        } else {
                            "no"
                        }
                    );
                    println!("  auth:      {:?}", diag.auth);
                    println!("  login cmd: {}", diag.login.full_command());
                }
            }
        }

        Commands::Route {
            task,
            prefer,
            model,
            require_deltas,
            require_os_sandbox,
            json,
        } => {
            let task_kind: TaskKind = task.parse().map_err(|e: String| e)?;
            let mut req = RoutingRequest::for_task(task_kind);
            req.preferred_agent = match prefer {
                Some(p) => Some(p.parse()?),
                None => None,
            };
            req.preferred_model = model;
            req.require_streaming_deltas = require_deltas;
            req.require_native_sandbox = require_os_sandbox;

            let decision = runtime.route_task(&req, None).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&decision)?);
            } else {
                println!(
                    "Selected agent: {} (score: {:.3})",
                    decision.selected, decision.selected_score
                );
                for cand in &decision.ranked {
                    let b = &cand.breakdown;
                    println!(
                        "  + {:<8} total={:.3} (cap={:.2}, task={:.2}, perf={:.2}, lat={:.2}, quota={:.2}, ctx={:.2}, pref={:.2}, auth={:.2})",
                        cand.agent.as_str(),
                        b.total,
                        b.capability,
                        b.task_affinity,
                        b.performance,
                        b.latency,
                        b.quota,
                        b.session_context,
                        b.user_preference,
                        b.auth_factor
                    );
                }
                for rej in &decision.rejected {
                    println!("  - {:<8} rejected: {}", rej.agent.as_str(), rej.reason);
                }
            }
        }

        Commands::Run {
            prompt,
            agent,
            prefer,
            task,
            model,
            effort,
            sandbox,
            require_os_sandbox,
            session,
            cwd: explicit_cwd,
            timeout,
            json_events,
        } => {
            let task_kind: TaskKind = task.parse().map_err(|e: String| e)?;
            let sandbox_policy: SandboxPolicy = sandbox.parse().map_err(|e: String| e)?;
            let working_dir = explicit_cwd.unwrap_or(cwd);

            let mut req = RunTaskRequest::new(prompt, working_dir);
            req.task_kind = task_kind;
            req.forced_agent = match agent {
                Some(a) => Some(a.parse()?),
                None => None,
            };
            req.preferred_agent = match prefer {
                Some(p) => Some(p.parse()?),
                None => None,
            };
            req.model = model;
            req.reasoning_effort = match effort {
                Some(e) => Some(e.parse().map_err(|err: String| err)?),
                None => None,
            };
            req.sandbox = sandbox_policy;
            req.require_os_sandbox = require_os_sandbox;
            req.session_id = session;
            req.timeout_secs = timeout;

            let cancel = install_ctrl_c_token();
            let mut rx = runtime.subscribe_events();
            let (done_tx, mut done_rx) = tokio::sync::oneshot::channel::<()>();

            let printer = tokio::spawn(async move {
                let mut printed_any_delta = false;
                loop {
                    tokio::select! {
                        recv = rx.recv() => {
                            match recv {
                                Ok(env) => print_envelope(env, json_events, &mut printed_any_delta),
                                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                                    eprintln!("[orchestra] warning: CLI consumer lagged and skipped {skipped} broadcast event(s)");
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                            }
                        }
                        _ = &mut done_rx => {
                            // Drain every remaining buffered event before exiting (never abort!).
                            loop {
                                match rx.try_recv() {
                                    Ok(env) => print_envelope(env, json_events, &mut printed_any_delta),
                                    Err(tokio::sync::broadcast::error::TryRecvError::Lagged(skipped)) => {
                                        eprintln!("[orchestra] warning: CLI consumer lagged and skipped {skipped} broadcast event(s)");
                                    }
                                    Err(tokio::sync::broadcast::error::TryRecvError::Empty)
                                    | Err(tokio::sync::broadcast::error::TryRecvError::Closed) => break,
                                }
                            }
                            break;
                        }
                    }
                }
            });

            let exec_res = runtime.execute(req, cancel).await;
            let _ = done_tx.send(());
            let _ = printer.await;

            let outcome = exec_res?;

            if !json_events {
                eprintln!(
                    "\n[orchestra] done | agent={} | session={} | duration={}ms",
                    outcome.result.agent, outcome.session_id, outcome.result.duration_ms
                );
            }
        }

        Commands::Agora {
            proposal,
            agents,
            rounds,
            moderator,
            no_synthesis,
            min_agents,
            cwd: explicit_cwd,
            timeout,
            out,
            json,
        } => {
            let working_dir = explicit_cwd.unwrap_or(cwd);
            let mut req = AgoraRequest::new(proposal, working_dir);
            req.rounds = rounds;
            req.synthesize = !no_synthesis;
            req.min_agents = min_agents;
            req.timeout_secs = Some(timeout);
            req.moderator = match moderator {
                Some(m) => Some(m.parse()?),
                None => None,
            };
            for raw_agent in agents {
                let trimmed = raw_agent.trim();
                if !trimmed.is_empty() {
                    req.participants.push(trimmed.parse()?);
                }
            }

            let report = runtime
                .run_agora_with_progress(req, install_ctrl_c_token(), |ev| match ev {
                    AgoraProgress::ParticipantsResolved {
                        participants,
                        skipped,
                    } => {
                        let list = participants
                            .iter()
                            .map(AgentKind::as_str)
                            .collect::<Vec<_>>()
                            .join(", ");
                        eprintln!("[agora] participants: {list}");
                        for s in skipped {
                            eprintln!("[agora] skipped {}: {}", s.agent, s.reason);
                        }
                    }
                    AgoraProgress::RoundStarted {
                        round,
                        total_rounds,
                        kind,
                        ..
                    } => {
                        let label = match kind {
                            AgoraRoundKind::Opening => "opening positions",
                            AgoraRoundKind::Rebuttal => "rebuttal",
                        };
                        eprintln!("[agora] round {round}/{total_rounds} ({label}) started...");
                    }
                    AgoraProgress::ContributionFinished {
                        round,
                        agent,
                        succeeded,
                        duration_ms,
                        error,
                    } => {
                        if succeeded {
                            eprintln!("[agora] round {round} | {agent}: ok ({duration_ms}ms)");
                        } else {
                            eprintln!(
                                "[agora] round {round} | {agent}: FAILED ({duration_ms}ms) — {}",
                                error.as_deref().unwrap_or("unknown error")
                            );
                        }
                    }
                    AgoraProgress::SynthesisStarted { moderator } => {
                        eprintln!("[agora] synthesis started (moderator: {moderator})...");
                    }
                    AgoraProgress::SynthesisFinished {
                        moderator,
                        succeeded,
                        duration_ms,
                    } => {
                        let status = if succeeded { "ok" } else { "FAILED" };
                        eprintln!(
                            "[agora] synthesis ({moderator}): {status} ({duration_ms}ms)"
                        );
                    }
                })
                .await?;

            let rendered = if json {
                serde_json::to_string_pretty(&report)?
            } else {
                format_agora_report_markdown(&report)
            };

            if let Some(path) = out {
                fs::write(&path, &rendered)?;
                eprintln!("[agora] report saved to {}", path.display());
            }
            println!("{rendered}");
        }

        Commands::Plan {
            request,
            agent,
            cwd: explicit_cwd,
            out,
        } => {
            let planner_agent = match agent {
                Some(a) => Some(a.parse()?),
                None => None,
            };
            let working_dir = explicit_cwd.unwrap_or(cwd);
            let validated = runtime
                .plan_task(&request, working_dir, planner_agent, install_ctrl_c_token())
                .await?;
            let rendered = serde_json::to_string_pretty(&validated)?;
            if let Some(path) = out {
                fs::write(&path, &rendered)?;
                eprintln!("Validated plan saved to {}", path.display());
            }
            println!("{rendered}");
        }

        Commands::RunPlan {
            plan_file,
            cwd: explicit_cwd,
            concurrency,
            retries,
            worktrees,
            fail_fast,
            max_per_agent,
            idle_timeout,
            no_resource_locks,
            allow_out_of_scope,
            events,
            json,
        } => {
            let raw = fs::read_to_string(&plan_file)?;
            let validated: ValidatedPlan = serde_json::from_str(&raw)?;
            let working_dir = explicit_cwd.unwrap_or(cwd);
            let cfg = SchedulerConfig {
                max_concurrency: concurrency,
                default_max_retries: retries,
                default_timeout_secs: None,
                failure_policy: if fail_fast {
                    FailurePolicy::FailFast
                } else {
                    FailurePolicy::ContinueIndependent
                },
                max_backoff_ms: Some(5_000),
                enforce_resource_locks: !no_resource_locks,
                default_idle_timeout_ms: idle_timeout.map(|s| s.saturating_mul(1_000)),
                ..SchedulerConfig::default()
            };

            let options = PlanRunOptions {
                use_worktrees: worktrees,
                max_per_agent,
                conversation_mode: false,
                enforce_file_scope: !allow_out_of_scope,
                observer: None,
                ..PlanRunOptions::default()
            };
            run_plan_and_report(&runtime, &validated, working_dir, cfg, options, events, json)
                .await?;
        }

        Commands::Parallel {
            prompts,
            file,
            cwd: explicit_cwd,
            concurrency,
            max_per_agent,
            retries,
            sandbox,
            timeout,
            idle_timeout,
            worktrees,
            events,
            json,
        } => {
            let mut all_prompts = prompts;
            if let Some(path) = file {
                let text = fs::read_to_string(&path)?;
                all_prompts.extend(
                    text.lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .map(str::to_string),
                );
            }
            let sandbox_policy: SandboxPolicy = sandbox.parse().map_err(|e: String| e)?;
            let validated = conversations_plan(&all_prompts, sandbox_policy, timeout)?;
            let working_dir = explicit_cwd.unwrap_or(cwd);
            let cfg = SchedulerConfig {
                max_concurrency: concurrency,
                default_max_retries: retries,
                default_timeout_secs: timeout,
                failure_policy: FailurePolicy::ContinueIndependent,
                max_backoff_ms: Some(5_000),
                default_idle_timeout_ms: idle_timeout.map(|s| s.saturating_mul(1_000)),
                ..SchedulerConfig::default()
            };
            let options = PlanRunOptions {
                use_worktrees: worktrees,
                max_per_agent: Some(max_per_agent),
                conversation_mode: true,
                observer: None,
                ..PlanRunOptions::default()
            };
            run_plan_and_report(&runtime, &validated, working_dir, cfg, options, events, json)
                .await?;
        }

        Commands::Validate {
            cwd: explicit_cwd,
            toolchain,
            json,
        } => {
            let working_dir = explicit_cwd.unwrap_or(cwd);
            let pipeline =
                ValidationPipeline::rust_workspace_preset(working_dir, toolchain.as_deref());
            let report = runtime.validate(&pipeline, install_ctrl_c_token()).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Validation passed={} ({}/{} checks, {}ms)",
                    report.passed, report.passed_checks, report.total_checks, report.duration_ms
                );
                for c in &report.checks {
                    let status = if c.passed { "PASS" } else { "FAIL" };
                    println!("  [{status}] {} ({:?}) — {}", c.name, c.kind, c.summary);
                }
            }
            if !report.passed {
                std::process::exit(1);
            }
        }

        Commands::Worktree { action } => {
            let default_mgr = WorktreeManager::new(cwd.join(".orchestra").join("worktrees"));
            let mgr = runtime.worktrees().unwrap_or(&default_mgr);
            match action {
                WorktreeAction::List { cwd: explicit_cwd } => {
                    let list = mgr.list(&explicit_cwd.unwrap_or(cwd))?;
                    if list.is_empty() {
                        println!("No managed worktrees.");
                    } else {
                        for p in list {
                            println!("{}", p.display());
                        }
                    }
                }
                WorktreeAction::Create {
                    label,
                    base,
                    cwd: explicit_cwd,
                } => {
                    let wt = mgr.create(
                        &explicit_cwd.unwrap_or(cwd),
                        label.as_deref(),
                        base.as_deref(),
                    )?;
                    println!("Created worktree '{}' at {}", wt.id, wt.root.display());
                }
                WorktreeAction::Remove {
                    path,
                    force,
                    cwd: explicit_cwd,
                } => {
                    mgr.remove(&explicit_cwd.unwrap_or(cwd), &path, force)?;
                    println!("Removed worktree {}", path.display());
                }
                WorktreeAction::Apply {
                    target,
                    cwd: explicit_cwd,
                } => {
                    let repo_dir = explicit_cwd.unwrap_or(cwd);
                    let sha = mgr.apply_commit_to_repo(&repo_dir, &target)?;
                    println!(
                        "Applied snapshot {} into {} (staged, not committed — review with `git status` / `git diff --cached`).",
                        &sha[..sha.len().min(12)],
                        repo_dir.display()
                    );
                }
            }
        }

        Commands::Memory { action } => {
            let Some(mem_arc) = runtime.memory() else {
                return Err("memory store is not initialized".into());
            };
            match action {
                MemoryAction::Summary => {
                    let mem = mem_arc.read().await;
                    match mem.load_summary()? {
                        Some(text) => println!("{text}"),
                        None => println!("(no consolidated memory_summary.md yet)"),
                    }
                }
                MemoryAction::List => {
                    let mem = mem_arc.read().await;
                    let items = mem.list_summaries()?;
                    if items.is_empty() {
                        println!("No rollout summaries recorded yet.");
                    } else {
                        for m in items {
                            println!(
                                "{} | uses={} | agent={} | {}",
                                m.slug, m.usage_count, m.agent, m.one_line_hint
                            );
                        }
                    }
                }
                MemoryAction::Search { query, limit } => {
                    let mem = mem_arc.read().await;
                    let res = mem.search(&query, limit, 0)?;
                    for hit in res.matches {
                        println!("{}:{} — {}", hit.path, hit.line_number, hit.snippet);
                    }
                }
                MemoryAction::Remember { text } => {
                    let mut mem = mem_arc.write().await;
                    let path = mem.add_ad_hoc_note(AdHocNoteKind::Remember, &text)?;
                    println!("Saved remember note at {}", path.display());
                }
                MemoryAction::Correct { text } => {
                    let mut mem = mem_arc.write().await;
                    let path = mem.add_ad_hoc_note(AdHocNoteKind::Correct, &text)?;
                    println!("Saved correction note at {}", path.display());
                }
                MemoryAction::Forget { text } => {
                    let mut mem = mem_arc.write().await;
                    let path = mem.add_ad_hoc_note(AdHocNoteKind::Forget, &text)?;
                    println!("Saved forget note at {}", path.display());
                }
                MemoryAction::Consolidate => {
                    let mut mem = mem_arc.write().await;
                    match mem.prepare_consolidation()? {
                        ConsolidationPlan::UpToDate => {
                            println!("Memory workspace is up to date (no Git diff; 0 work needed).");
                        }
                        ConsolidationPlan::NeedsConsolidation { pruned_count, .. } => {
                            mem.consolidate_deterministically()?;
                            println!(
                                "Consolidated memory_summary.md (<10 KB) and reset Git baseline (pruned {pruned_count} stale summaries)."
                            );
                        }
                    }
                }
            }
        }

        Commands::Sessions { json } => {
            let sessions = runtime.list_sessions().await;
            if json {
                println!("{}", serde_json::to_string_pretty(&sessions)?);
            } else if sessions.is_empty() {
                println!("No Orchestra sessions recorded yet.");
            } else {
                for s in sessions {
                    let bindings: Vec<String> = s
                        .provider_bindings
                        .iter()
                        .map(|(k, v)| format!("{k}={}", v.provider_session_id))
                        .collect();
                    println!(
                        "{} | turns={} | cwd={} | providers=[{}]",
                        s.id,
                        s.turns.len(),
                        s.working_dir.display(),
                        bindings.join(", ")
                    );
                }
            }
        }
    }

    Ok(())
}

/// Build a plan of independent conversations: one task per prompt, no dependencies.
fn conversations_plan(
    prompts: &[String],
    sandbox: SandboxPolicy,
    timeout_secs: Option<u64>,
) -> Result<ValidatedPlan, Box<dyn std::error::Error>> {
    if prompts.is_empty() {
        return Err("no prompts given: pass them as arguments or with --file".into());
    }
    let tasks = prompts
        .iter()
        .enumerate()
        .map(|(i, prompt)| {
            let title: String = prompt.chars().take(60).collect();
            let mut task = PlannedTask::new(format!("c{}", i + 1), title, prompt.clone());
            task.sandbox = sandbox;
            task.timeout_secs = timeout_secs;
            task
        })
        .collect();
    let plan = TaskPlan {
        plan_id: Uuid::new_v4(),
        goal: format!("{} parallel conversations", prompts.len()),
        requirements: Vec::new(),
        constraints: Vec::new(),
        tasks,
        created_at: chrono::Utc::now(),
    };
    Ok(validate_plan(plan)?)
}

/// Run a plan and print its result. With `events`, progress is streamed as JSON lines and the
/// last line is `{"type":"plan_report","report":...}`.
async fn run_plan_and_report(
    runtime: &Arc<OrchestraRuntime>,
    validated: &ValidatedPlan,
    working_dir: PathBuf,
    cfg: SchedulerConfig,
    mut options: PlanRunOptions,
    events: bool,
    json: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let printer = if events {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<SchedulerEvent>();
        options.observer = Some(tx);
        Some(tokio::spawn(async move {
            let stdout = io::stdout();
            while let Some(event) = rx.recv().await {
                if let Ok(line) = serde_json::to_string(&event) {
                    let mut out = stdout.lock();
                    let _ = writeln!(out, "{line}");
                    let _ = out.flush();
                }
            }
        }))
    } else {
        None
    };

    let result = runtime
        .execute_plan_with(validated, working_dir, cfg, options, install_ctrl_c_token())
        .await;
    // All observer senders are dropped once the run returns; let the printer finish.
    if let Some(printer) = printer {
        let _ = printer.await;
    }
    let report = result?;

    if events {
        let line = serde_json::json!({ "type": "plan_report", "report": report });
        println!("{line}");
    } else if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "Plan {} | succeeded={} | duration={}ms",
            report.plan_id, report.succeeded, report.duration_ms
        );
        for task in &report.tasks {
            println!(
                "  [{}] {:?} | attempts={} | agent={:?} | {}ms",
                task.task_id, task.state, task.attempts, task.assigned_agent, task.duration_ms
            );
            if let Some(wt) = &task.worktree {
                match &task.result_commit {
                    Some(sha) => println!(
                        "      changes kept for review in {} (snapshot {})",
                        wt.display(),
                        &sha[..sha.len().min(12)]
                    ),
                    None => println!("      changes kept for review in {}", wt.display()),
                }
            }
        }
    }
    if !report.succeeded {
        std::process::exit(1);
    }
    Ok(())
}

fn install_ctrl_c_token() -> CancellationToken {
    let cancel = CancellationToken::new();
    let cancel_sig = cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            eprintln!("\n[orchestra] cancellation requested (Ctrl+C)...");
            cancel_sig.cancel();
        }
    });
    cancel
}

fn print_envelope(
    env: orchestra_events::EventEnvelope,
    json_events: bool,
    printed_any_delta: &mut bool,
) {
    if json_events {
        if let Ok(line) = serde_json::to_string(&env) {
            println!("{line}");
        }
        return;
    }
    match env.event {
        AgentEvent::SessionStarted {
            provider_session_id,
            model,
        } => {
            let m = model.as_deref().unwrap_or("default");
            eprintln!(
                "[{}] session started: {} (model: {})",
                env.agent, provider_session_id, m
            );
        }
        AgentEvent::TextDelta { text } => {
            *printed_any_delta = true;
            print!("{text}");
            let _ = io::stdout().flush();
        }
        AgentEvent::MessageCompleted { text } => {
            if !*printed_any_delta {
                println!("{text}");
            } else {
                println!();
            }
            *printed_any_delta = false;
        }
        AgentEvent::ToolCallStarted { name, .. } => {
            eprintln!("\n[{}] tool started: {}", env.agent, name);
        }
        AgentEvent::ToolCallCompleted { name, status, .. } => {
            eprintln!("[{}] tool completed: {} ({:?})", env.agent, name, status);
        }
        AgentEvent::FileChanged { changes, status } => {
            let paths: Vec<String> = changes.into_iter().map(|c| c.path).collect();
            eprintln!(
                "[{}] files changed ({:?}): {}",
                env.agent,
                status,
                paths.join(", ")
            );
        }
        AgentEvent::RateLimitDetected { message, .. } => {
            eprintln!("[{}] RATE LIMIT: {}", env.agent, message);
        }
        AgentEvent::Error { message, fatal } => {
            let label = if fatal { "ERROR" } else { "WARN" };
            eprintln!("[{}] {}: {}", env.agent, label, message);
        }
        _ => {}
    }
}

fn format_auth_short(auth: &AuthStatus) -> &'static str {
    match auth {
        AuthStatus::Authenticated { .. } => "authenticated",
        AuthStatus::Unauthenticated { .. } => "unauthenticated",
        AuthStatus::Unknown { .. } => "unknown",
    }
}
