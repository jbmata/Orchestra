//! Comprehensive integration and regression tests covering Phase 1, Phase 2, and all
//! reliability/security audit findings (argument & stdin verification, real cancellation,
//! fatal JSONL errors on exit 0, 2000-event backpressure, persistent router learning,
//! OS sandbox enforcement, and DAG reassignment).

use orchestra_agent_api::{
    AgentBackend, AgentError, SandboxPolicy, TaskExecutionRequest, TaskKind,
};
use orchestra_agent_claude::ClaudeAdapter;
use orchestra_agent_codex::CodexAdapter;
use orchestra_agent_gemini::GeminiAdapter;
use orchestra_events::{AgentEvent, AgentKind};
use orchestra_memory::{AdHocNoteKind, ConsolidationPlan};
use orchestra_router::{RouterConfig, RoutingRequest};
use orchestra_runtime::{
    AgoraError, AgoraRequest, AgoraRoundKind, OrchestraRuntime, RunTaskRequest, RuntimeError,
};
use orchestra_scheduler::{FailurePolicy, ScheduledTaskState, SchedulerConfig};
use orchestra_validator::{FileAssertionSpec, ValidationPipeline};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tempfile::tempdir;
use tokio_util::sync::CancellationToken;

#[cfg(unix)]
fn write_mock_script(dir: &Path, name: &str, body_unix: &str, _body_win: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body_unix}\n")).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
    path
}

#[cfg(windows)]
fn write_mock_script(dir: &Path, name: &str, _body_unix: &str, body_win: &str) -> PathBuf {
    let path = dir.join(format!("{name}.cmd"));
    fs::write(&path, format!("@echo off\r\n{body_win}\r\n")).unwrap();
    path
}

fn create_mock_codex(dir: &Path, capture_args: &Path) -> PathBuf {
    let unix = format!(
        r#"
if [ "$1" = "--version" ]; then echo "codex-cli 0.99.0-mock"; exit 0; fi
if [ "$1" = "login" ] && [ "$2" = "status" ]; then echo "Logged in using ChatGPT" >&2; exit 0; fi
echo "$@" >> "{}"
echo '{{"type":"thread.started","thread_id":"codex-thread-42"}}'
echo '{{"type":"turn.started"}}'
echo '{{"type":"item.completed","item":{{"id":"item_1","type":"file_change","status":"completed","changes":[{{"path":"src/main.rs","kind":"update"}}]}}}}'
echo '{{"type":"item.completed","item":{{"id":"item_2","type":"agent_message","text":"Codex updated src/main.rs"}}}}'
echo '{{"type":"turn.completed","usage":{{"input_tokens":100,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":25,"reasoning_output_tokens":5}}}}'
"#,
        capture_args.display()
    );
    let win = format!(
        r#"
if "%~1"=="--version" (echo codex-cli 0.99.0-mock & exit /b 0)
if "%~1"=="login" if "%~2"=="status" (echo Logged in using ChatGPT 1>&2 & exit /b 0)
echo %* >> "{}"
echo {{"type":"thread.started","thread_id":"codex-thread-42"}}
echo {{"type":"turn.started"}}
echo {{"type":"item.completed","item":{{"id":"item_1","type":"file_change","status":"completed","changes":[{{"path":"src/main.rs","kind":"update"}}]}}}}
echo {{"type":"item.completed","item":{{"id":"item_2","type":"agent_message","text":"Codex updated src/main.rs"}}}}
echo {{"type":"turn.completed","usage":{{"input_tokens":100,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":25,"reasoning_output_tokens":5}}}}
"#,
        capture_args.display()
    );
    write_mock_script(dir, "mock-codex", &unix, &win)
}

fn create_mock_codex_rate_limited(dir: &Path) -> PathBuf {
    let unix = r#"
if [ "$1" = "--version" ]; then echo "codex-cli 0.99.0-mock"; exit 0; fi
if [ "$1" = "login" ] && [ "$2" = "status" ]; then echo "Logged in using ChatGPT" >&2; exit 0; fi
echo '{"type":"turn.failed","error":{"message":"HTTP 429 Too Many Requests: rate limit exceeded"}}'
exit 1
"#;
    let win = r#"
if "%~1"=="--version" (echo codex-cli 0.99.0-mock & exit /b 0)
if "%~1"=="login" if "%~2"=="status" (echo Logged in using ChatGPT 1>&2 & exit /b 0)
echo {"type":"turn.failed","error":{"message":"HTTP 429 Too Many Requests: rate limit exceeded"}}
exit /b 1
"#;
    write_mock_script(dir, "mock-codex-rl", unix, win)
}

fn create_mock_claude_capturing_stdin(dir: &Path, capture_stdin: &Path) -> PathBuf {
    let unix = format!(
        r#"
if [ "$1" = "--version" ]; then echo "claude 2.1.0-mock"; exit 0; fi
if [ "$1" = "auth" ] && [ "$2" = "status" ]; then echo '{{"loggedIn":true,"authMethod":"claude.ai","email":"user@example.com"}}'; exit 0; fi
cat > "{}"
echo '{{"type":"system","subtype":"init","session_id":"claude-sess-77","model":"claude-sonnet-4-5"}}'
echo '{{"type":"stream_event","event":{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"Claude reviewed "}}}}}}'
echo '{{"type":"stream_event","event":{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"the patch."}}}}}}'
echo '{{"type":"result","subtype":"success","result":"Claude reviewed the patch.","session_id":"claude-sess-77","duration_ms":320,"usage":{{"input_tokens":90,"output_tokens":18}}}}'
"#,
        capture_stdin.display()
    );
    let win = format!(
        r#"
if "%~1"=="--version" (echo claude 2.1.0-mock & exit /b 0)
if "%~1"=="auth" if "%~2"=="status" (echo {{"loggedIn":true,"authMethod":"claude.ai","email":"user@example.com"}} & exit /b 0)
more > "{}"
echo {{"type":"system","subtype":"init","session_id":"claude-sess-77","model":"claude-sonnet-4-5"}}
echo {{"type":"stream_event","event":{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"Claude reviewed "}}}}}}
echo {{"type":"stream_event","event":{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"the patch."}}}}}}
echo {{"type":"result","subtype":"success","result":"Claude reviewed the patch.","session_id":"claude-sess-77","duration_ms":320,"usage":{{"input_tokens":90,"output_tokens":18}}}}
"#,
        capture_stdin.display()
    );
    write_mock_script(dir, "mock-claude", &unix, &win)
}

fn create_mock_gemini_planner(dir: &Path) -> PathBuf {
    let plan_json = r#"{\"goal\":\"Build and verify feature\",\"requirements\":[\"Modular design\"],\"constraints\":[],\"tasks\":[{\"id\":\"t1\",\"title\":\"Implement core\",\"description\":\"Build core logic\",\"task_kind\":\"coding\",\"dependencies\":[],\"affected_files\":[\"src/core.rs\"],\"priority\":\"high\"},{\"id\":\"t2\",\"title\":\"Write docs\",\"description\":\"Document module\",\"task_kind\":\"documentation\",\"dependencies\":[],\"affected_files\":[\"README.md\"],\"priority\":\"normal\"},{\"id\":\"t3\",\"title\":\"Verify integration\",\"description\":\"Run tests\",\"task_kind\":\"testing\",\"dependencies\":[\"t1\",\"t2\"],\"priority\":\"critical\"}]}"#;
    let unix = format!(
        r#"
if [ "$1" = "--version" ]; then echo "gemini 0.9.0-mock"; exit 0; fi
echo '{{"type":"init","session_id":"gemini-plan-1","model":"gemini-2.5-pro"}}'
echo '{{"type":"message","role":"assistant","content":"{plan_json}","delta":false}}'
echo '{{"type":"result","status":"success","stats":{{"input_tokens":70,"output_tokens":110,"duration_ms":180}}}}'
"#
    );
    let win = format!(
        r#"
if "%~1"=="--version" (echo gemini 0.9.0-mock & exit /b 0)
echo {{"type":"init","session_id":"gemini-plan-1","model":"gemini-2.5-pro"}}
echo {{"type":"message","role":"assistant","content":"{plan_json}","delta":false}}
echo {{"type":"result","status":"success","stats":{{"input_tokens":70,"output_tokens":110,"duration_ms":180}}}}
"#
    );
    write_mock_script(dir, "mock-gemini-plan", &unix, &win)
}

fn create_mock_gemini(dir: &Path) -> PathBuf {
    let unix = r#"
if [ "$1" = "--version" ]; then echo "gemini 0.9.0-mock"; exit 0; fi
echo '{"type":"init","session_id":"gemini-uuid-99","model":"gemini-2.5-pro"}'
echo '{"type":"message","role":"assistant","content":"Gemini verified ","delta":true}'
echo '{"type":"message","role":"assistant","content":"all docs.","delta":true}'
echo '{"type":"result","status":"success","stats":{"input_tokens":60,"output_tokens":14,"duration_ms":210}}'
"#;
    let win = r#"
if "%~1"=="--version" (echo gemini 0.9.0-mock & exit /b 0)
echo {"type":"init","session_id":"gemini-uuid-99","model":"gemini-2.5-pro"}
echo {"type":"message","role":"assistant","content":"Gemini verified ","delta":true}
echo {"type":"message","role":"assistant","content":"all docs.","delta":true}
echo {"type":"result","status":"success","stats":{"input_tokens":60,"output_tokens":14,"duration_ms":210}}
"#;
    write_mock_script(dir, "mock-gemini", unix, win)
}

#[tokio::test]
async fn end_to_end_detect_route_stream_and_verified_handoff_args_across_adapters() {
    let tmp = tempdir().unwrap();
    let storage = tmp.path().join(".orchestra").join("sessions");
    let codex_args_log = tmp.path().join("codex_args.txt");
    let claude_stdin_log = tmp.path().join("claude_stdin.txt");

    let codex_bin = create_mock_codex(tmp.path(), &codex_args_log);
    let claude_bin = create_mock_claude_capturing_stdin(tmp.path(), &claude_stdin_log);
    let gemini_bin = create_mock_gemini(tmp.path());

    let mut runtime = OrchestraRuntime::empty(Some(storage), RouterConfig::default()).unwrap();
    runtime.register_backend(Arc::new(CodexAdapter::with_binary(codex_bin)));
    runtime.register_backend(Arc::new(ClaudeAdapter::with_binary(claude_bin)));
    runtime.register_backend(Arc::new(GeminiAdapter::with_binary(gemini_bin)));

    let diags = runtime.detect_all().await;
    assert_eq!(diags.len(), 3);
    assert!(diags.iter().all(|d| d.availability.installed));

    let mut rx = runtime.subscribe_events();

    // Turn 1: Codex
    let mut req1 = RunTaskRequest::new("Update main.rs", tmp.path().to_path_buf());
    req1.forced_agent = Some(AgentKind::Codex);
    req1.task_kind = TaskKind::Coding;
    let out1 = runtime
        .execute(req1, CancellationToken::new())
        .await
        .expect("codex task succeeds");
    assert_eq!(out1.result.final_text, "Codex updated src/main.rs");

    // Turn 2: Switch to Claude -> verify actual handoff prompt arrived on Claude's stdin!
    let mut req2 = RunTaskRequest::new("Review the change", tmp.path().to_path_buf());
    req2.session_id = Some(out1.session_id);
    req2.forced_agent = Some(AgentKind::Claude);
    req2.task_kind = TaskKind::CodeReview;
    let out2 = runtime
        .execute(req2, CancellationToken::new())
        .await
        .expect("claude task succeeds");
    assert_eq!(out2.result.final_text, "Claude reviewed the patch.");

    let captured_handoff = fs::read_to_string(&claude_stdin_log).expect("claude captured stdin");
    assert!(
        captured_handoff.contains("Context transferred"),
        "expected handoff header in Claude stdin, got: {captured_handoff}"
    );
    assert!(
        captured_handoff.contains("src/main.rs"),
        "expected changed file in Claude stdin, got: {captured_handoff}"
    );
    assert!(
        captured_handoff.contains("Review the change"),
        "expected new prompt in Claude stdin"
    );

    // Turn 3: Return to Codex -> verify `resume codex-thread-42` was actually passed on CLI!
    let mut req3 = RunTaskRequest::new("Apply review feedback", tmp.path().to_path_buf());
    req3.session_id = Some(out1.session_id);
    req3.forced_agent = Some(AgentKind::Codex);
    req3.task_kind = TaskKind::Coding;
    runtime
        .execute(req3, CancellationToken::new())
        .await
        .expect("codex resume succeeds");

    let captured_codex_args = fs::read_to_string(&codex_args_log).expect("codex captured args");
    assert!(
        captured_codex_args.contains("resume codex-thread-42"),
        "expected Codex CLI to receive resume + thread id, got: {captured_codex_args}"
    );

    // Turn 4: Gemini
    let mut req4 = RunTaskRequest::new("Verify docs", tmp.path().to_path_buf());
    req4.session_id = Some(out1.session_id);
    req4.forced_agent = Some(AgentKind::Gemini);
    req4.task_kind = TaskKind::Documentation;
    let out4 = runtime
        .execute(req4, CancellationToken::new())
        .await
        .expect("gemini task succeeds");
    assert_eq!(out4.result.final_text, "Gemini verified all docs.");

    let mut observed_deltas = 0usize;
    let mut observed_file_changes = 0usize;
    while let Ok(env) = rx.try_recv() {
        match env.event {
            AgentEvent::TextDelta { .. } => observed_deltas += 1,
            AgentEvent::FileChanged { .. } => observed_file_changes += 1,
            _ => {}
        }
    }
    assert!(observed_deltas >= 4);
    assert!(observed_file_changes >= 1);
}

#[tokio::test]
async fn regression_fatal_jsonl_with_exit_zero_fails_all_three_adapters() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();

    for (name, line) in [
        (
            "codex",
            r#"{"type":"turn.failed","error":{"message":"internal failure"}}"#,
        ),
        (
            "claude",
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"internal failure"}"#,
        ),
        (
            "gemini",
            r#"{"type":"result","status":"error","error":{"message":"internal failure"}}"#,
        ),
    ] {
        let unix = format!("echo '{line}'\nexit 0");
        let win = format!("echo {line}\r\nexit /b 0");
        let binary = write_mock_script(dir, &format!("fatal-{name}"), &unix, &win);

        let adapter: Box<dyn AgentBackend> = match name {
            "codex" => Box::new(CodexAdapter::with_binary(binary)),
            "claude" => Box::new(ClaudeAdapter::with_binary(binary)),
            _ => Box::new(GeminiAdapter::with_binary(binary)),
        };

        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let result = adapter
            .execute_task(
                TaskExecutionRequest::new("test", dir.to_path_buf()),
                tx,
                CancellationToken::new(),
            )
            .await;

        let mut saw_fatal = false;
        while let Some(ev) = rx.recv().await {
            if matches!(ev, AgentEvent::Error { fatal: true, .. }) {
                saw_fatal = true;
            }
        }
        assert!(saw_fatal, "{name} should emit fatal AgentEvent::Error");
        assert!(
            matches!(result, Err(AgentError::ExecutionFailed { .. })),
            "{name} MUST fail on fatal protocol error even when exit code is 0, got: {result:?}"
        );
    }
}

#[tokio::test]
async fn regression_burst_2000_events_with_paused_consumer_drops_zero_events() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();

    let mut unix = String::new();
    let mut win = String::new();
    for _ in 0..2000 {
        unix.push_str("echo '{\"type\":\"item.completed\",\"item\":{\"id\":\"i\",\"type\":\"agent_message\",\"text\":\"chunk\"}}'\n");
        win.push_str("echo {\"type\":\"item.completed\",\"item\":{\"id\":\"i\",\"type\":\"agent_message\",\"text\":\"chunk\"}}\r\n");
    }
    let binary = write_mock_script(dir, "burst-codex", &unix, &win);

    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let receiver = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mut count = 0usize;
        while let Some(ev) = rx.recv().await {
            if matches!(ev, AgentEvent::MessageCompleted { .. }) {
                count += 1;
            }
        }
        count
    });

    CodexAdapter::with_binary(binary)
        .execute_task(
            TaskExecutionRequest::new("burst", dir.to_path_buf()),
            tx,
            CancellationToken::new(),
        )
        .await
        .expect("burst execution succeeds");

    let received = receiver.await.unwrap();
    assert_eq!(
        received, 2000,
        "zero events may be dropped under backpressure"
    );
}

#[tokio::test]
async fn regression_paused_event_consumer_cannot_block_adapter_cancellation() {
    let tmp = tempdir().unwrap();
    let binary = write_mock_script(
        tmp.path(),
        "paused-events",
        "echo '{\"type\":\"error\",\"message\":\"internal failure\"}'",
        "echo {\"type\":\"error\",\"message\":\"internal failure\"}",
    );
    let backends: Vec<Box<dyn AgentBackend>> = vec![
        Box::new(CodexAdapter::with_binary(binary.clone())),
        Box::new(ClaudeAdapter::with_binary(binary.clone())),
        Box::new(GeminiAdapter::with_binary(binary)),
    ];

    for backend in backends {
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        let (tx, _paused_receiver) = tokio::sync::mpsc::channel(1);
        let execution = backend.execute_task(
            TaskExecutionRequest::new("test", tmp.path().to_path_buf()),
            tx,
            cancel,
        );
        let cancel_later = async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            trigger.cancel();
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(execution, cancel_later)
        })
        .await
        .expect("a paused event consumer must not block cancellation");
        assert!(matches!(result, Err(AgentError::Cancelled { .. })));
    }
}

#[tokio::test]
async fn regression_paused_event_consumer_cannot_block_completion_timeout() {
    let tmp = tempdir().unwrap();
    let binary = write_mock_script(tmp.path(), "paused-completion", "exit 0", "exit /b 0");
    let backends: Vec<Box<dyn AgentBackend>> = vec![
        Box::new(CodexAdapter::with_binary(binary.clone())),
        Box::new(ClaudeAdapter::with_binary(binary.clone())),
        Box::new(GeminiAdapter::with_binary(binary)),
    ];

    for backend in backends {
        let (tx, _paused_receiver) = tokio::sync::mpsc::channel(1);
        let mut request = TaskExecutionRequest::new("test", tmp.path().to_path_buf());
        request.timeout_secs = Some(1);
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            backend.execute_task(request, tx, CancellationToken::new()),
        )
        .await
        .expect("a paused event consumer must not block the completion timeout");
        assert!(matches!(result, Err(AgentError::Timeout { .. })));
    }
}

#[tokio::test]
async fn regression_claude_rejects_unverified_os_sandbox_before_launch() {
    let adapter = ClaudeAdapter::with_binary(PathBuf::from("nonexistent-claude"));
    assert!(!adapter.capabilities().native_sandbox);
    let mut request = TaskExecutionRequest::new("test", std::env::temp_dir());
    request.require_os_sandbox = true;
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    let result = adapter
        .execute_task(request, tx, CancellationToken::new())
        .await;
    assert!(matches!(result, Err(AgentError::UnsupportedSandbox { .. })));
}

#[tokio::test]
async fn regression_real_cancellation_aborts_running_adapter_cleanly() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();
    let marker = dir.join("should_not_exist.txt");

    let unix = format!("sleep 5\necho late > \"{}\"", marker.display());
    let win = format!(
        "powershell -NoProfile -Command \"Start-Sleep -Seconds 5; Set-Content -Path '{}' -Value 'late'\"",
        marker.display()
    );
    let binary = write_mock_script(dir, "slow-codex", &unix, &win);

    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        cancel_trigger.cancel();
    });

    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    let res = CodexAdapter::with_binary(binary)
        .execute_task(
            TaskExecutionRequest::new("slow", dir.to_path_buf()),
            tx,
            cancel,
        )
        .await;
    assert!(matches!(res, Err(AgentError::Cancelled { .. })));
    let mut cancellation_reported = false;
    while let Ok(event) = rx.try_recv() {
        cancellation_reported |= matches!(event, AgentEvent::TurnCancelled { .. });
    }
    assert!(
        cancellation_reported,
        "active observers must receive cancellation"
    );

    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!marker.exists(), "cancelled process must not write later");
}

#[tokio::test]
async fn regression_router_learning_persists_across_runtime_restarts_and_os_sandbox_is_enforced() {
    let tmp = tempdir().unwrap();
    let storage = tmp.path().join(".orchestra").join("sessions");
    let claude_stdin = tmp.path().join("claude_stdin_persist.txt");

    let codex_rl = create_mock_codex_rate_limited(tmp.path());
    let claude_bin = create_mock_claude_capturing_stdin(tmp.path(), &claude_stdin);
    let gemini_bin = create_mock_gemini(tmp.path());

    // First runtime instance: Codex gets rate-limited, Claude succeeds -> persisted to router_profiles.toml.
    {
        let mut rt1 =
            OrchestraRuntime::empty(Some(storage.clone()), RouterConfig::default()).unwrap();
        rt1.register_backend(Arc::new(CodexAdapter::with_binary(codex_rl.clone())));
        rt1.register_backend(Arc::new(ClaudeAdapter::with_binary(claude_bin.clone())));
        rt1.register_backend(Arc::new(GeminiAdapter::with_binary(gemini_bin.clone())));

        let mut fail_req = RunTaskRequest::new("fail codex", tmp.path().to_path_buf());
        fail_req.forced_agent = Some(AgentKind::Codex);
        fail_req.task_kind = TaskKind::Debugging;
        assert!(
            rt1.execute(fail_req, CancellationToken::new())
                .await
                .is_err()
        );

        let mut ok_req = RunTaskRequest::new("succeed claude", tmp.path().to_path_buf());
        ok_req.forced_agent = Some(AgentKind::Claude);
        ok_req.task_kind = TaskKind::Debugging;
        rt1.execute(ok_req, CancellationToken::new()).await.unwrap();
    }

    // Second fresh runtime instance (simulating next CLI command) loads learned profiles!
    let mut rt2 = OrchestraRuntime::empty(Some(storage), RouterConfig::default()).unwrap();
    rt2.register_backend(Arc::new(CodexAdapter::with_binary(codex_rl)));
    rt2.register_backend(Arc::new(ClaudeAdapter::with_binary(claude_bin)));
    rt2.register_backend(Arc::new(GeminiAdapter::with_binary(gemini_bin)));

    let decision = rt2
        .route_task(&RoutingRequest::for_task(TaskKind::Debugging), None)
        .await
        .unwrap();
    assert_eq!(
        decision.selected,
        AgentKind::Claude,
        "fresh runtime must remember learned outcomes from disk"
    );

    // Gemini explicitly rejects `require_os_sandbox: true` rather than pretending it guarantees OS isolation.
    let mut strict_req = RunTaskRequest::new("strict", tmp.path().to_path_buf());
    strict_req.forced_agent = Some(AgentKind::Gemini);
    strict_req.sandbox = SandboxPolicy::ReadOnly;
    strict_req.require_os_sandbox = true;
    let err = rt2
        .execute(strict_req, CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        orchestra_runtime::RuntimeError::Agent(AgentError::UnsupportedSandbox { .. })
    ));
}

#[tokio::test]
async fn phase2_plan_dag_reassignment_memory_and_validation_end_to_end() {
    let tmp = tempdir().unwrap();
    let storage = tmp.path().join(".orchestra").join("sessions");
    let claude_stdin = tmp.path().join("claude_p2_stdin.txt");

    let codex_rl = create_mock_codex_rate_limited(tmp.path());
    let claude_bin = create_mock_claude_capturing_stdin(tmp.path(), &claude_stdin);
    let gemini_planner = create_mock_gemini_planner(tmp.path());

    let mut runtime = OrchestraRuntime::empty(Some(storage), RouterConfig::default()).unwrap();
    runtime.register_backend(Arc::new(CodexAdapter::with_binary(codex_rl)));
    runtime.register_backend(Arc::new(ClaudeAdapter::with_binary(claude_bin)));
    runtime.register_backend(Arc::new(GeminiAdapter::with_binary(gemini_planner)));
    let runtime = Arc::new(runtime);

    let validated = runtime
        .plan_task(
            "Build core module, docs, and verify integration",
            tmp.path().to_path_buf(),
            Some(AgentKind::Gemini),
            CancellationToken::new(),
        )
        .await
        .expect("planning succeeds and produces valid DAG");
    assert_eq!(validated.waves.len(), 2);
    assert_eq!(validated.plan.tasks.len(), 3);

    let report = runtime
        .execute_plan(
            &validated,
            tmp.path().to_path_buf(),
            SchedulerConfig {
                max_concurrency: 2,
                default_max_retries: 2,
                default_timeout_secs: Some(15),
                failure_policy: FailurePolicy::ContinueIndependent,
                max_backoff_ms: Some(15),
                ..SchedulerConfig::default()
            },
            false,
            CancellationToken::new(),
        )
        .await
        .expect("DAG executes cleanly");

    assert!(report.succeeded);
    assert!(
        report
            .tasks
            .iter()
            .all(|t| t.state == ScheduledTaskState::Completed)
    );
    assert!(
        report
            .tasks
            .iter()
            .any(|t| t.assigned_agent == Some(AgentKind::Claude))
    );

    let mem_arc = runtime.memory().expect("memory store initialized");
    {
        let mut mem = mem_arc.write().await;
        mem.add_ad_hoc_note(
            AdHocNoteKind::Remember,
            "Prefer deterministic validation first",
        )
        .unwrap();
        assert!(mem.consolidate_deterministically().unwrap());
        let summary = mem.load_summary().unwrap().unwrap();
        assert!(summary.contains("Prefer deterministic validation first"));
        assert_eq!(
            mem.prepare_consolidation().unwrap(),
            ConsolidationPlan::UpToDate
        );
    }

    let artifact = tmp.path().join("verified.txt");
    fs::write(&artifact, "ALL GREEN\n").unwrap();
    let pipeline = ValidationPipeline::new().add_file_assertion(FileAssertionSpec {
        name: "artifact_ok".to_string(),
        path: artifact,
        must_exist: true,
        must_contain: vec!["ALL GREEN".to_string()],
        must_not_contain: vec!["FAIL".to_string()],
        required: true,
    });
    let val_report = runtime
        .validate(&pipeline, CancellationToken::new())
        .await
        .unwrap();
    assert!(val_report.passed);
    assert_eq!(val_report.passed_checks, 1);

    runtime.enable_bandit_router(0.3).await;
    let decision = runtime
        .route_task(&RoutingRequest::for_task(TaskKind::Coding), None)
        .await
        .unwrap();
    assert!(matches!(
        decision.selected,
        AgentKind::Codex | AgentKind::Claude | AgentKind::Gemini
    ));
}

#[tokio::test]
async fn agora_multi_round_debate_shares_arguments_and_synthesizes() {
    let tmp = tempdir().unwrap();
    let storage = tmp.path().join(".orchestra").join("sessions");
    let codex_args_log = tmp.path().join("codex_args.txt");
    let claude_stdin_log = tmp.path().join("claude_stdin.txt");

    let codex_bin = create_mock_codex(tmp.path(), &codex_args_log);
    let claude_bin = create_mock_claude_capturing_stdin(tmp.path(), &claude_stdin_log);
    let gemini_bin = create_mock_gemini(tmp.path());

    let mut runtime = OrchestraRuntime::empty(Some(storage), RouterConfig::default()).unwrap();
    runtime.register_backend(Arc::new(CodexAdapter::with_binary(codex_bin)));
    runtime.register_backend(Arc::new(ClaudeAdapter::with_binary(claude_bin)));
    runtime.register_backend(Arc::new(GeminiAdapter::with_binary(gemini_bin)));

    let mut req = AgoraRequest::new(
        "Adoptar caché local SQLite para resultados de pruebas",
        tmp.path().to_path_buf(),
    );
    req.rounds = 2;
    req.moderator = Some(AgentKind::Gemini);
    req.timeout_secs = Some(20);

    let report = runtime
        .run_agora(req, CancellationToken::new())
        .await
        .expect("Agora debate completes across all 3 agents");

    assert_eq!(
        report.participants,
        vec![AgentKind::Codex, AgentKind::Claude, AgentKind::Gemini]
    );
    assert!(report.skipped_agents.is_empty());
    assert_eq!(report.rounds.len(), 2);
    assert_eq!(report.rounds[0].kind, AgoraRoundKind::Opening);
    assert_eq!(report.rounds[1].kind, AgoraRoundKind::Rebuttal);
    assert!(
        report
            .rounds
            .iter()
            .all(|r| r.contributions.len() == 3 && r.contributions.iter().all(|c| c.succeeded))
    );

    // Claude's Round 2 prompt (captured via stdin because it's multiline) must include
    // Codex's and Gemini's Round 1 arguments so real cross-examination took place.
    let claude_round2_prompt = fs::read_to_string(&claude_stdin_log).unwrap();
    assert!(claude_round2_prompt.contains("RONDA 2"));
    assert!(claude_round2_prompt.contains("Codex updated src/main.rs"));
    assert!(claude_round2_prompt.contains("Gemini verified all docs."));
    assert!(claude_round2_prompt.contains("[claude (tu intervención anterior)]"));

    // Codex was invoked strictly in read-only sandbox mode.
    let codex_args = fs::read_to_string(&codex_args_log).unwrap();
    assert!(codex_args.contains("read-only"));

    let synthesis = report.synthesis.expect("moderator synthesis present");
    assert_eq!(synthesis.moderator, AgentKind::Gemini);
    assert!(synthesis.summary.contains("Gemini verified all docs."));

    // Synthesis is recorded in local Markdown memory.
    let mem_arc = runtime.memory().expect("memory initialized");
    let summaries = mem_arc.read().await.list_summaries().unwrap();
    assert!(summaries.iter().any(|s| s.slug.contains("agora-debate")));
}

#[tokio::test]
async fn agora_handles_partial_agent_failure_and_enforces_min_agents() {
    let tmp = tempdir().unwrap();
    let claude_stdin_log = tmp.path().join("claude_stdin.txt");
    let claude_bin = create_mock_claude_capturing_stdin(tmp.path(), &claude_stdin_log);

    // 1. Only 1 agent registered with default min_agents=2 -> NotEnoughAgents.
    let mut single_rt = OrchestraRuntime::empty(None, RouterConfig::default()).unwrap();
    single_rt.register_backend(Arc::new(ClaudeAdapter::with_binary(claude_bin.clone())));
    let err = single_rt
        .run_agora(
            AgoraRequest::new("Migrar módulo X", tmp.path().to_path_buf()),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        RuntimeError::Agora(AgoraError::NotEnoughAgents {
            required: 2,
            available: 1,
            ..
        })
    ));

    // 2. Two agents participate, Codex fails with rate limit -> debate continues and
    //    auto-selects Claude as moderator for synthesis.
    let failing_codex = create_mock_codex_rate_limited(tmp.path());
    let mut rt = OrchestraRuntime::empty(None, RouterConfig::default()).unwrap();
    rt.register_backend(Arc::new(CodexAdapter::with_binary(failing_codex)));
    rt.register_backend(Arc::new(ClaudeAdapter::with_binary(claude_bin)));

    let mut req = AgoraRequest::new("Reescribir router en otro módulo", tmp.path().to_path_buf());
    req.rounds = 1;
    req.moderator = Some(AgentKind::Codex); // fails -> must fall back to Claude

    let report = rt
        .run_agora(req, CancellationToken::new())
        .await
        .expect("Agora succeeds even if one participant fails");

    assert_eq!(report.rounds.len(), 1);
    let codex_turn = report.rounds[0]
        .contributions
        .iter()
        .find(|c| c.agent == AgentKind::Codex)
        .unwrap();
    let claude_turn = report.rounds[0]
        .contributions
        .iter()
        .find(|c| c.agent == AgentKind::Claude)
        .unwrap();
    assert!(!codex_turn.succeeded);
    assert!(codex_turn.error.is_some());
    assert!(claude_turn.succeeded);

    let synth = report.synthesis.expect("fallback synthesis succeeded");
    assert_eq!(synth.moderator, AgentKind::Claude);
}

fn create_mock_gemini_writer(dir: &Path) -> PathBuf {
    let unix = r#"
if [ "$1" = "--version" ]; then echo "gemini 0.9.0-mock"; exit 0; fi
echo "edited by agent" > agent-output.txt
echo '{"type":"init","session_id":"gemini-writer-1","model":"gemini-2.5-pro"}'
echo '{"type":"message","role":"assistant","content":"Wrote agent-output.txt","delta":false}'
echo '{"type":"result","status":"success","stats":{"input_tokens":10,"output_tokens":5,"duration_ms":20}}'
"#;
    let win = r#"
if "%~1"=="--version" (echo gemini 0.9.0-mock & exit /b 0)
echo edited by agent> agent-output.txt
echo {"type":"init","session_id":"gemini-writer-1","model":"gemini-2.5-pro"}
echo {"type":"message","role":"assistant","content":"Wrote agent-output.txt","delta":false}
echo {"type":"result","status":"success","stats":{"input_tokens":10,"output_tokens":5,"duration_ms":20}}
"#;
    write_mock_script(dir, "mock-gemini-writer", unix, win)
}

fn git(cwd: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .status()
        .expect("git is installed");
    assert!(status.success(), "git {args:?} failed");
}

fn init_repo_with_commit(repo: &Path) {
    fs::create_dir_all(repo).unwrap();
    git(repo, &["init"]);
    git(repo, &["config", "user.email", "test@example.com"]);
    git(repo, &["config", "user.name", "Test User"]);
    fs::write(repo.join("README.md"), "hello\n").unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "init"]);
}

fn single_task_plan() -> orchestra_planner::ValidatedPlan {
    orchestra_planner::parse_and_validate_plan(
        r#"{"goal":"Edit a file","requirements":[],"constraints":[],"tasks":[{"id":"t1","title":"Write output","description":"Create agent-output.txt","task_kind":"coding","dependencies":[],"affected_files":["agent-output.txt"],"priority":"normal"}]}"#,
    )
    .expect("valid single-task plan")
}

fn worktree_test_config() -> SchedulerConfig {
    SchedulerConfig {
        max_concurrency: 1,
        default_max_retries: 0,
        default_timeout_secs: Some(15),
        failure_policy: FailurePolicy::FailFast,
        max_backoff_ms: Some(15),
        ..SchedulerConfig::default()
    }
}

fn runtime_with_gemini(storage_root: &Path, gemini_bin: PathBuf) -> Arc<OrchestraRuntime> {
    let mut runtime = OrchestraRuntime::empty(
        Some(storage_root.join("sessions")),
        RouterConfig::default(),
    )
    .unwrap();
    runtime.register_backend(Arc::new(GeminiAdapter::with_binary(gemini_bin)));
    Arc::new(runtime)
}

#[tokio::test]
async fn regression_run_plan_worktrees_refuses_folder_without_git_instead_of_running_unisolated() {
    let tmp = tempdir().unwrap();
    let project = tmp.path().join("project");
    fs::create_dir_all(&project).unwrap();
    let runtime = runtime_with_gemini(
        &tmp.path().join("state"),
        create_mock_gemini_writer(tmp.path()),
    );

    let result = runtime
        .execute_plan(
            &single_task_plan(),
            project.clone(),
            worktree_test_config(),
            true,
            CancellationToken::new(),
        )
        .await;

    match result {
        Err(RuntimeError::Sandbox(err)) => {
            assert!(err.to_string().contains("not inside a Git repository"), "{err}")
        }
        other => panic!("expected a sandbox error, got {other:?}"),
    }
    assert!(
        !project.join("agent-output.txt").exists(),
        "the agent must not run in the shared folder when isolation is impossible"
    );

    // A repository without commits is refused as well.
    git(&project, &["init"]);
    let result = runtime
        .execute_plan(
            &single_task_plan(),
            project.clone(),
            worktree_test_config(),
            true,
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(result, Err(RuntimeError::Sandbox(_))), "{result:?}");
    assert!(!project.join("agent-output.txt").exists());
}

#[tokio::test]
async fn regression_run_plan_keeps_worktree_with_changes_for_review() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo_with_commit(&repo);
    let runtime = runtime_with_gemini(
        &tmp.path().join("state"),
        create_mock_gemini_writer(tmp.path()),
    );

    let report = runtime
        .execute_plan(
            &single_task_plan(),
            repo.clone(),
            worktree_test_config(),
            true,
            CancellationToken::new(),
        )
        .await
        .expect("plan runs");

    assert!(report.succeeded, "{report:?}");
    let task = &report.tasks[0];
    let wt = task.worktree.as_ref().expect("worktree with changes is kept");
    assert_eq!(
        fs::read_to_string(wt.join("agent-output.txt")).unwrap().trim(),
        "edited by agent"
    );
    assert!(
        !repo.join("agent-output.txt").exists(),
        "the source repository stays untouched"
    );
    let json = serde_json::to_value(&report).unwrap();
    assert!(json["tasks"][0]["worktree"].is_string(), "{json}");
}

#[tokio::test]
async fn regression_run_plan_discards_worktree_left_untouched() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo_with_commit(&repo);
    let state = tmp.path().join("state");
    let runtime = runtime_with_gemini(&state, create_mock_gemini(tmp.path()));

    let report = runtime
        .execute_plan(
            &single_task_plan(),
            repo.clone(),
            worktree_test_config(),
            true,
            CancellationToken::new(),
        )
        .await
        .expect("plan runs");

    assert!(report.succeeded, "{report:?}");
    assert!(report.tasks[0].worktree.is_none());
    let leftovers: Vec<_> = fs::read_dir(state.join("worktrees"))
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    assert!(leftovers.is_empty(), "clean worktree should be removed: {leftovers:?}");
}

/// One step of a scripted fake `codex app-server`.
enum Step {
    /// Read one line from the client and append it to the capture file.
    Recv,
    /// Write one JSON line to the client.
    Send(&'static str),
}

/// Write a fake `codex` binary whose `app-server` subcommand follows `steps`, recording every
/// line it receives in `capture`. The same script is rendered for PowerShell and POSIX sh.
fn create_mock_app_server(dir: &Path, name: &str, capture: &Path, steps: &[Step]) -> PathBuf {
    let mut ps = String::new();
    ps.push_str("if ($args[0] -eq '--version') { 'codex-cli 0.99.0-mock'; exit 0 }\r\n");
    ps.push_str(
        "if ($args[0] -eq 'login') { [Console]::Error.WriteLine('Logged in using ChatGPT'); exit 0 }\r\n",
    );
    ps.push_str(&format!("$capture = '{}'\r\n", capture.display()));
    ps.push_str("function Send($s) { [Console]::Out.WriteLine($s); [Console]::Out.Flush() }\r\n");
    ps.push_str(
        "function Recv { $l = [Console]::In.ReadLine(); if ($null -ne $l) { Add-Content -Path $capture -Value $l } }\r\n",
    );
    let mut sh = String::new();
    sh.push_str("if [ \"$1\" = \"--version\" ]; then echo \"codex-cli 0.99.0-mock\"; exit 0; fi\n");
    sh.push_str(
        "if [ \"$1\" = \"login\" ]; then echo \"Logged in using ChatGPT\" >&2; exit 0; fi\n",
    );
    sh.push_str(&format!(
        "recv() {{ IFS= read -r line && printf '%s\\n' \"$line\" >> '{}'; }}\n",
        capture.display()
    ));
    for step in steps {
        match step {
            Step::Recv => {
                ps.push_str("Recv\r\n");
                sh.push_str("recv\n");
            }
            Step::Send(json) => {
                ps.push_str(&format!("Send '{json}'\r\n"));
                sh.push_str(&format!("printf '%s\\n' '{json}'\n"));
            }
        }
    }
    // Wait for the client to close stdin, as the real server does.
    ps.push_str("while ($null -ne [Console]::In.ReadLine()) {}\r\nexit 0\r\n");
    sh.push_str("while IFS= read -r line; do :; done\nexit 0\n");

    let script = dir.join(format!("{name}.ps1"));
    fs::write(&script, ps).unwrap();
    let win = format!(
        "powershell -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\nexit /b %errorlevel%",
        script.display()
    );
    write_mock_script(dir, name, &sh, &win)
}

fn app_server_handshake() -> Vec<Step> {
    vec![
        Step::Recv, // initialize
        Step::Send(
            r#"{"id":1,"result":{"userAgent":"mock","codexHome":"/home/mock/.codex","platformFamily":"windows","platformOs":"windows"}}"#,
        ),
        Step::Recv, // initialized
        Step::Recv, // thread/start
        Step::Send(r#"{"method":"thread/started","params":{"thread":{"id":"thr-1"}}}"#),
        Step::Send(r#"{"id":2,"result":{"thread":{"id":"thr-1"},"model":"gpt-mock"}}"#),
    ]
}

fn read_capture(path: &Path) -> Vec<serde_json::Value> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("bad line {l}: {e}")))
        .collect()
}

#[tokio::test]
async fn codex_app_server_answers_approvals_with_policy_engine_and_streams_turn() {
    let tmp = tempdir().unwrap();
    let capture = tmp.path().join("app_server_capture.jsonl");
    let mut steps = app_server_handshake();
    steps.extend([
        Step::Recv, // turn/start
        Step::Send(
            r#"{"method":"turn/started","params":{"threadId":"thr-1","turn":{"id":"turn-1","status":"inProgress"}}}"#,
        ),
        Step::Send(r#"{"id":3,"result":{"turn":{"id":"turn-1","status":"inProgress"}}}"#),
        // A destructive command: the default policy denies it.
        Step::Send(
            r#"{"method":"item/started","params":{"threadId":"thr-1","turnId":"turn-1","startedAtMs":0,"item":{"type":"commandExecution","id":"c1","command":"rm -rf /","cwd":"/repo","status":"inProgress"}}}"#,
        ),
        Step::Send(
            r#"{"id":"srv-1","method":"item/commandExecution/requestApproval","params":{"threadId":"thr-1","turnId":"turn-1","itemId":"c1","startedAtMs":0,"command":"rm -rf /","cwd":"/repo","reason":"clean up"}}"#,
        ),
        Step::Recv, // decision for srv-1
        Step::Send(
            r#"{"method":"item/completed","params":{"threadId":"thr-1","turnId":"turn-1","completedAtMs":0,"item":{"type":"commandExecution","id":"c1","command":"rm -rf /","cwd":"/repo","status":"declined"}}}"#,
        ),
        // An edit inside the workspace: allowed.
        Step::Send(
            r#"{"method":"item/started","params":{"threadId":"thr-1","turnId":"turn-1","startedAtMs":0,"item":{"type":"fileChange","id":"f1","status":"inProgress","changes":[{"path":"src/lib.rs","kind":{"type":"update","move_path":null},"diff":""}]}}}"#,
        ),
        Step::Send(
            r#"{"id":"srv-2","method":"item/fileChange/requestApproval","params":{"threadId":"thr-1","turnId":"turn-1","itemId":"f1","startedAtMs":0}}"#,
        ),
        Step::Recv, // decision for srv-2
        Step::Send(
            r#"{"method":"item/completed","params":{"threadId":"thr-1","turnId":"turn-1","completedAtMs":0,"item":{"type":"fileChange","id":"f1","status":"completed","changes":[{"path":"src/lib.rs","kind":{"type":"update","move_path":null},"diff":""}]}}}"#,
        ),
        Step::Send(
            r#"{"method":"item/agentMessage/delta","params":{"threadId":"thr-1","turnId":"turn-1","itemId":"m1","delta":"Do"}}"#,
        ),
        Step::Send(
            r#"{"method":"item/agentMessage/delta","params":{"threadId":"thr-1","turnId":"turn-1","itemId":"m1","delta":"ne"}}"#,
        ),
        Step::Send(
            r#"{"method":"item/completed","params":{"threadId":"thr-1","turnId":"turn-1","completedAtMs":0,"item":{"type":"agentMessage","id":"m1","text":"Done"}}}"#,
        ),
        Step::Send(
            r#"{"method":"thread/tokenUsage/updated","params":{"threadId":"thr-1","turnId":"turn-1","tokenUsage":{"total":{"totalTokens":150,"inputTokens":120,"cachedInputTokens":0,"outputTokens":30,"reasoningOutputTokens":0},"last":{"totalTokens":150,"inputTokens":120,"cachedInputTokens":0,"outputTokens":30,"reasoningOutputTokens":0},"modelContextWindow":null}}}"#,
        ),
        Step::Send(
            r#"{"method":"turn/completed","params":{"threadId":"thr-1","turn":{"id":"turn-1","status":"completed","error":null,"durationMs":42}}}"#,
        ),
    ]);
    let bin = create_mock_app_server(tmp.path(), "mock-codex-app-server", &capture, &steps);

    let storage = tmp.path().join(".orchestra").join("sessions");
    let runtime = OrchestraRuntime::empty(Some(storage), RouterConfig::default()).unwrap();
    let adapter = CodexAdapter::with_binary(bin).with_app_server(runtime.approval_handler());
    assert!(adapter.capabilities().streaming_deltas);

    let workspace = tmp.path().join("repo");
    fs::create_dir_all(&workspace).unwrap();
    let mut request = TaskExecutionRequest::new("Fix the build", workspace);
    request.timeout_secs = Some(60);
    let (tx, mut rx) = tokio::sync::mpsc::channel(256);
    let result = adapter
        .execute_task(request, tx, CancellationToken::new())
        .await
        .expect("turn completes");

    assert_eq!(result.final_text, "Done");
    assert_eq!(result.provider_session_id.as_deref(), Some("thr-1"));
    assert_eq!(result.usage.as_ref().map(|u| u.input_tokens), Some(120));

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    let deltas: String = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(deltas, "Done");
    let permissions: Vec<&String> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::PermissionRequested {
                reason: Some(r), ..
            } => Some(r),
            _ => None,
        })
        .collect();
    assert_eq!(permissions.len(), 2, "{events:?}");
    assert!(permissions[0].starts_with("denied"), "{permissions:?}");
    assert!(permissions[1].starts_with("approved"), "{permissions:?}");

    // What Codex actually received.
    let sent = read_capture(&capture);
    let methods: Vec<&str> = sent.iter().filter_map(|m| m["method"].as_str()).collect();
    assert_eq!(
        methods,
        ["initialize", "initialized", "thread/start", "turn/start"]
    );
    assert!(sent.iter().all(|m| m.get("jsonrpc").is_none()));
    assert_eq!(sent[2]["params"]["approvalPolicy"], "untrusted");
    assert_eq!(sent[2]["params"]["sandbox"], "workspace-write");
    assert_eq!(sent[3]["params"]["input"][0]["text"], "Fix the build");
    let decision = |id: &str| {
        sent.iter()
            .find(|m| m["id"] == id)
            .map(|m| m["result"]["decision"].clone())
    };
    assert_eq!(decision("srv-1"), Some(serde_json::json!("decline")));
    assert_eq!(decision("srv-2"), Some(serde_json::json!("accept")));

    // Both decisions are in the audit log.
    let audit = fs::read_to_string(tmp.path().join(".orchestra").join("audit.jsonl")).unwrap();
    assert!(
        audit.contains("approve_command") && audit.contains("\"deny\""),
        "{audit}"
    );
    assert!(audit.contains("approve_file_change"), "{audit}");
}

#[tokio::test]
async fn codex_app_server_cancellation_interrupts_turn_cooperatively() {
    let tmp = tempdir().unwrap();
    let capture = tmp.path().join("interrupt_capture.jsonl");
    let mut steps = app_server_handshake();
    steps.extend([
        Step::Recv, // turn/start
        Step::Send(
            r#"{"method":"turn/started","params":{"threadId":"thr-1","turn":{"id":"turn-1","status":"inProgress"}}}"#,
        ),
        Step::Send(r#"{"id":3,"result":{"turn":{"id":"turn-1","status":"inProgress"}}}"#),
        Step::Recv, // turn/interrupt
        Step::Send(r#"{"id":4,"result":{}}"#),
        Step::Send(
            r#"{"method":"turn/completed","params":{"threadId":"thr-1","turn":{"id":"turn-1","status":"interrupted","error":null}}}"#,
        ),
    ]);
    let bin = create_mock_app_server(tmp.path(), "mock-codex-interrupt", &capture, &steps);
    let adapter = CodexAdapter::with_binary(bin)
        .with_app_server(Arc::new(orchestra_agent_api::DenyAllApprovals));

    let cancel = CancellationToken::new();
    let (tx, mut rx) = tokio::sync::mpsc::channel(256);
    let watcher_cancel = cancel.clone();
    let watcher = tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            if matches!(ev, AgentEvent::TurnStarted) {
                watcher_cancel.cancel();
            }
        }
    });

    let mut request = TaskExecutionRequest::new("Long task", tmp.path().to_path_buf());
    request.timeout_secs = Some(60);
    let result = adapter.execute_task(request, tx, cancel).await;
    assert!(
        matches!(result, Err(AgentError::Cancelled { .. })),
        "{result:?}"
    );
    watcher.await.unwrap();

    // The turn was interrupted through the protocol, not by killing the process.
    let sent = read_capture(&capture);
    let interrupt = sent
        .iter()
        .find(|m| m["method"] == "turn/interrupt")
        .expect("turn/interrupt was sent");
    assert_eq!(interrupt["params"]["threadId"], "thr-1");
    assert_eq!(interrupt["params"]["turnId"], "turn-1");
}

/// Codex mock that takes about one second and records its arguments.
fn create_slow_mock_codex(dir: &Path, capture_args: &Path) -> PathBuf {
    let unix = format!(
        r#"
if [ "$1" = "--version" ]; then echo "codex-cli 0.99.0-mock"; exit 0; fi
if [ "$1" = "login" ] && [ "$2" = "status" ]; then echo "Logged in using ChatGPT" >&2; exit 0; fi
echo "$@" >> "{}"
sleep 1
echo '{{"type":"thread.started","thread_id":"codex-par"}}'
echo '{{"type":"item.completed","item":{{"id":"m","type":"agent_message","text":"codex done"}}}}'
echo '{{"type":"turn.completed","usage":{{"input_tokens":1,"cached_input_tokens":0,"output_tokens":1}}}}'
"#,
        capture_args.display()
    );
    let win = format!(
        r#"
if "%~1"=="--version" (echo codex-cli 0.99.0-mock & exit /b 0)
if "%~1"=="login" if "%~2"=="status" (echo Logged in using ChatGPT 1>&2 & exit /b 0)
echo %* >> "{}"
powershell -NoProfile -Command "Start-Sleep -Seconds 1"
echo {{"type":"thread.started","thread_id":"codex-par"}}
echo {{"type":"item.completed","item":{{"id":"m","type":"agent_message","text":"codex done"}}}}
echo {{"type":"turn.completed","usage":{{"input_tokens":1,"cached_input_tokens":0,"output_tokens":1}}}}
"#,
        capture_args.display()
    );
    write_mock_script(dir, "mock-codex-slow", &unix, &win)
}

/// Gemini mock that takes about one second.
fn create_slow_mock_gemini(dir: &Path) -> PathBuf {
    let unix = r#"
if [ "$1" = "--version" ]; then echo "gemini 0.9.0-mock"; exit 0; fi
sleep 1
echo '{"type":"init","session_id":"gemini-par","model":"gemini-2.5-pro"}'
echo '{"type":"message","role":"assistant","content":"gemini done","delta":false}'
echo '{"type":"result","status":"success","stats":{"input_tokens":1,"output_tokens":1,"duration_ms":1}}'
"#;
    let win = r#"
if "%~1"=="--version" (echo gemini 0.9.0-mock & exit /b 0)
powershell -NoProfile -Command "Start-Sleep -Seconds 1"
echo {"type":"init","session_id":"gemini-par","model":"gemini-2.5-pro"}
echo {"type":"message","role":"assistant","content":"gemini done","delta":false}
echo {"type":"result","status":"success","stats":{"input_tokens":1,"output_tokens":1,"duration_ms":1}}
"#;
    write_mock_script(dir, "mock-gemini-slow", unix, win)
}

#[tokio::test]
async fn parallel_conversations_respect_per_agent_limit_and_stream_progress() {
    use orchestra_planner::{PlannedTask, TaskPlan, validate_plan};
    use orchestra_runtime::PlanRunOptions;
    use orchestra_scheduler::SchedulerEvent;

    let tmp = tempdir().unwrap();
    let codex_args = tmp.path().join("codex_par_args.txt");
    let mut runtime = OrchestraRuntime::empty(None, RouterConfig::default()).unwrap();
    runtime.register_backend(Arc::new(CodexAdapter::with_binary(create_slow_mock_codex(
        tmp.path(),
        &codex_args,
    ))));
    runtime.register_backend(Arc::new(GeminiAdapter::with_binary(
        create_slow_mock_gemini(tmp.path()),
    )));
    let runtime = Arc::new(runtime);

    let tasks = (1..=4)
        .map(|i| {
            let mut t = PlannedTask::new(format!("c{i}"), format!("chat {i}"), format!("hola {i}"));
            t.sandbox = SandboxPolicy::ReadOnly;
            t
        })
        .collect();
    let validated = validate_plan(TaskPlan {
        plan_id: uuid::Uuid::new_v4(),
        goal: "4 parallel conversations".to_string(),
        requirements: Vec::new(),
        constraints: Vec::new(),
        tasks,
        created_at: chrono::Utc::now(),
    })
    .unwrap();

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let options = PlanRunOptions {
        use_worktrees: false,
        max_per_agent: Some(1),
        conversation_mode: true,
        observer: Some(tx),
        ..PlanRunOptions::default()
    };
    let config = SchedulerConfig {
        max_concurrency: 4,
        default_max_retries: 0,
        default_timeout_secs: Some(30),
        failure_policy: FailurePolicy::ContinueIndependent,
        max_backoff_ms: Some(10),
        ..SchedulerConfig::default()
    };
    let started = std::time::Instant::now();
    let report = runtime
        .execute_plan_with(
            &validated,
            tmp.path().to_path_buf(),
            config,
            options,
            CancellationToken::new(),
        )
        .await
        .expect("conversations run");
    let elapsed = started.elapsed();

    assert!(report.succeeded, "{report:?}");
    assert!(report.tasks.iter().all(|t| t.session_id.is_some()));
    let agents: std::collections::HashSet<_> = report
        .tasks
        .iter()
        .filter_map(|t| t.assigned_agent.clone())
        .collect();
    assert_eq!(agents.len(), 2, "both providers share the work: {report:?}");
    // Four ~1 s conversations, one per provider at a time: at least two rounds.
    assert!(
        elapsed >= Duration::from_millis(1900),
        "per-agent limit not applied: finished in {elapsed:?}"
    );

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(matches!(events.first(), Some(SchedulerEvent::PlanStarted { tasks, .. }) if tasks.len() == 4));
    assert!(matches!(events.last(), Some(SchedulerEvent::PlanFinished { succeeded: true, .. })));
    let count = |f: &dyn Fn(&SchedulerEvent) -> bool| events.iter().filter(|e| f(e)).count();
    assert_eq!(count(&|e| matches!(e, SchedulerEvent::TaskAgentAssigned { .. })), 4);
    assert_eq!(count(&|e| matches!(e, SchedulerEvent::TaskFinished { .. })), 4);
    assert_eq!(
        count(&|e| matches!(
            e,
            SchedulerEvent::TaskActivity {
                event: AgentEvent::MessageCompleted { .. },
                ..
            }
        )),
        4,
        "each conversation's answer is relayed live"
    );

    // Conversation mode sends the prompt unchanged.
    let args = fs::read_to_string(&codex_args).unwrap();
    assert!(args.contains("hola"), "{args}");
    assert!(!args.contains("Task ["), "{args}");
}

/// Gemini mock that, like Gemini CLI 0.71, refuses untrusted folders unless `--skip-trust` is passed.
fn create_mock_gemini_requiring_trust(dir: &Path) -> PathBuf {
    let refusal = "Gemini CLI is not running in a trusted directory. To proceed, either use `--skip-trust`, set the `GEMINI_CLI_TRUST_WORKSPACE=true` environment variable, or trust this directory in interactive mode.";
    let unix = format!(
        r#"
if [ "$1" = "--version" ]; then echo "gemini 0.71.1-mock"; exit 0; fi
case "$*" in
  *--skip-trust*) ;;
  *) printf '\033[31m%s\033[0m\n' '{refusal}' >&2; exit 1 ;;
esac
echo '{{"type":"init","session_id":"gemini-trusted","model":"gemini-2.5-pro"}}'
echo '{{"type":"message","role":"assistant","content":"trusted run","delta":false}}'
echo '{{"type":"result","status":"success","stats":{{"input_tokens":1,"output_tokens":1,"duration_ms":1}}}}'
"#
    );
    let win = format!(
        "if \"%~1\"==\"--version\" (echo gemini 0.71.1-mock & exit /b 0)\r\n\
         echo %* | findstr /C:\"--skip-trust\" >nul || (echo \u{1b}[31m{refusal}\u{1b}[0m 1>&2 & exit /b 1)\r\n\
         echo {{\"type\":\"init\",\"session_id\":\"gemini-trusted\",\"model\":\"gemini-2.5-pro\"}}\r\n\
         echo {{\"type\":\"message\",\"role\":\"assistant\",\"content\":\"trusted run\",\"delta\":false}}\r\n\
         echo {{\"type\":\"result\",\"status\":\"success\",\"stats\":{{\"input_tokens\":1,\"output_tokens\":1,\"duration_ms\":1}}}}"
    );
    write_mock_script(dir, "mock-gemini-trust", &unix, &win)
}

#[tokio::test]
async fn gemini_untrusted_folder_gives_clear_error_and_trust_option_runs() {
    let tmp = tempdir().unwrap();
    let bin = create_mock_gemini_requiring_trust(tmp.path());
    let mut request = TaskExecutionRequest::new("hola", tmp.path().to_path_buf());
    request.timeout_secs = Some(30);

    // Default: no `--skip-trust`; the refusal becomes an actionable, colour-free error.
    let (tx, _rx) = tokio::sync::mpsc::channel(64);
    let err = GeminiAdapter::with_binary(bin.clone())
        .execute_task(request.clone(), tx, CancellationToken::new())
        .await
        .expect_err("untrusted folder is refused");
    let message = err.to_string();
    assert!(message.contains("does not trust the folder"), "{message}");
    assert!(message.contains("--gemini-trust-workspace"), "{message}");
    assert!(!message.contains('\u{1b}'), "ANSI codes leaked: {message:?}");

    // Opt-in: the adapter passes `--skip-trust` and the run succeeds.
    let (tx, _rx) = tokio::sync::mpsc::channel(64);
    let result = GeminiAdapter::with_binary(bin)
        .with_trusted_workspace(true)
        .execute_task(request, tx, CancellationToken::new())
        .await
        .expect("trusted run succeeds");
    assert_eq!(result.final_text, "trusted run");
}

/// `agy` mock: behaviour chosen by the prompt text, as documented for `agy -p --output-format stream-json`.
fn create_mock_agy(dir: &Path, capture_args: &Path) -> PathBuf {
    let ok = [
        r#"{"event":"init","conversation_id":"conv-42","init":{"cwd":".","tools":[],"permission_mode":"request-review"}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"conv-42","step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"Hola desde agy"}}"#,
        r#"{"event":"result","result":{"conversation_id":"conv-42","status":"SUCCESS","response":"Hola desde agy","duration_seconds":0.4,"num_turns":1,"usage":{"input_tokens":5,"output_tokens":4,"thinking_tokens":0,"cache_read_tokens":0,"total_tokens":9}}}"#,
    ];
    let unix_ok: String = ok.iter().map(|l| format!("echo '{l}'\n")).collect();
    let win_ok: String = ok.iter().map(|l| format!("echo {l}\r\n")).collect();
    let unix = format!(
        r#"
if [ "$1" = "--version" ]; then echo "agy 1.6.0-mock"; exit 0; fi
echo "$@" >> "{cap}"
case "$2" in
  silent) exit 0 ;;
  noauth) echo "Error: authentication required" >&2; exit 1 ;;
esac
{unix_ok}"#,
        cap = capture_args.display()
    );
    let win = format!(
        "if \"%~1\"==\"--version\" (echo agy 1.6.0-mock & exit /b 0)\r\n\
         echo %* >> \"{cap}\"\r\n\
         if \"%~2\"==\"silent\" exit /b 0\r\n\
         if \"%~2\"==\"noauth\" (echo Error: authentication required 1>&2 & exit /b 1)\r\n\
         {win_ok}",
        cap = capture_args.display()
    );
    write_mock_script(dir, "mock-agy", &unix, &win)
}

#[tokio::test]
async fn antigravity_adapter_runs_headless_and_reports_silent_or_unauthenticated_runs() {
    use orchestra_agent_antigravity::AntigravityAdapter;

    let tmp = tempdir().unwrap();
    let capture = tmp.path().join("agy_args.txt");
    let adapter = AntigravityAdapter::with_binary(create_mock_agy(tmp.path(), &capture));

    let detected = adapter.detect().await.unwrap();
    assert!(detected.installed);
    assert_eq!(detected.version.as_deref(), Some("agy 1.6.0-mock"));

    let run = |prompt: &str| {
        let mut req = TaskExecutionRequest::new(prompt, tmp.path().to_path_buf());
        req.sandbox = SandboxPolicy::ReadOnly;
        req.timeout_secs = Some(30);
        req
    };

    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let result = adapter
        .execute_task(run("hola"), tx, CancellationToken::new())
        .await
        .expect("successful run");
    assert_eq!(result.final_text, "Hola desde agy");
    assert_eq!(result.provider_session_id.as_deref(), Some("conv-42"));
    assert_eq!(result.agent, AgentKind::Antigravity);
    let mut saw_delta = false;
    while let Ok(ev) = rx.try_recv() {
        saw_delta |= matches!(ev, AgentEvent::TextDelta { .. });
    }
    assert!(saw_delta, "text arrives as deltas");
    let args = fs::read_to_string(&capture).unwrap();
    assert!(args.contains("-p hola") && args.contains("--output-format stream-json") && args.contains("--mode plan"), "{args}");

    // Exit 0 with no output must not be reported as success.
    let (tx, _rx) = tokio::sync::mpsc::channel(64);
    let err = adapter
        .execute_task(run("silent"), tx, CancellationToken::new())
        .await
        .expect_err("silent run is a failure");
    assert!(err.to_string().contains("no result"), "{err}");

    let (tx, _rx) = tokio::sync::mpsc::channel(64);
    let err = adapter
        .execute_task(run("noauth"), tx, CancellationToken::new())
        .await
        .expect_err("missing sign-in");
    assert!(matches!(err, AgentError::NotAuthenticated { .. }), "{err}");
}

#[tokio::test]
async fn regression_failed_first_turn_does_not_persist_orphan_session() {
    let tmp = tempdir().unwrap();
    let storage = tmp.path().join(".orchestra").join("sessions");

    // 1. No eligible backend -> routing fails and must leave 0 session files on disk.
    let empty_rt = OrchestraRuntime::empty(Some(storage.clone()), RouterConfig::default()).unwrap();
    let res = empty_rt
        .execute(
            RunTaskRequest::new("hello", tmp.path().to_path_buf()),
            CancellationToken::new(),
        )
        .await;
    assert!(res.is_err());
    assert!(empty_rt.list_sessions().await.is_empty());
    let json_count = fs::read_dir(&storage)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("json"))
        .count();
    assert_eq!(json_count, 0, "routing failure must not create orphan session JSON");

    // 2. Failing adapter on first turn -> still 0 session files on disk.
    let failing_codex = create_mock_codex_rate_limited(tmp.path());
    let mut rt = OrchestraRuntime::empty(Some(storage.clone()), RouterConfig::default()).unwrap();
    rt.register_backend(Arc::new(CodexAdapter::with_binary(failing_codex)));
    let mut fail_req = RunTaskRequest::new("hello", tmp.path().to_path_buf());
    fail_req.forced_agent = Some(AgentKind::Codex);
    assert!(rt.execute(fail_req, CancellationToken::new()).await.is_err());
    assert!(rt.list_sessions().await.is_empty());

    // 3. Successful turn persists the session with the exact session_id emitted in EventBus.
    let codex_args = tmp.path().join("codex_sess_args.txt");
    let ok_codex = create_mock_codex(tmp.path(), &codex_args);
    let mut ok_rt = OrchestraRuntime::empty(Some(storage.clone()), RouterConfig::default()).unwrap();
    ok_rt.register_backend(Arc::new(CodexAdapter::with_binary(ok_codex)));
    let mut rx = ok_rt.subscribe_events();
    let mut ok_req = RunTaskRequest::new("primer turno", tmp.path().to_path_buf());
    ok_req.forced_agent = Some(AgentKind::Codex);
    let outcome = ok_rt
        .execute(ok_req, CancellationToken::new())
        .await
        .expect("turn succeeds");

    let mut saw_matching_session = false;
    while let Ok(env) = rx.try_recv() {
        if env.session_id.as_deref() == Some(&outcome.session_id.to_string()) {
            saw_matching_session = true;
        }
    }
    assert!(saw_matching_session, "streamed events carry the persisted session_id");
    let persisted = ok_rt.get_session(outcome.session_id).await.expect("session persisted");
    assert_eq!(persisted.turns.len(), 1);
}

#[tokio::test]
async fn rtos_scheduler_serializes_overlapping_writers_in_runtime_plan() {
    use orchestra_planner::{PlannedTask, TaskPlan, validate_plan};
    use orchestra_runtime::PlanRunOptions;
    use orchestra_scheduler::SchedulerEvent;

    let tmp = tempdir().unwrap();
    let codex_args = tmp.path().join("codex_rtos_args.txt");
    let mut runtime = OrchestraRuntime::empty(None, RouterConfig::default()).unwrap();
    runtime.register_backend(Arc::new(CodexAdapter::with_binary(create_mock_codex(
        tmp.path(),
        &codex_args,
    ))));
    let runtime = Arc::new(runtime);

    let mut t1 = PlannedTask::new("a1", "Edit shared A", "first edit");
    t1.affected_files = vec!["src/app.rs".to_string()];
    t1.sandbox = SandboxPolicy::WorkspaceWrite;

    let mut t2 = PlannedTask::new("a2", "Edit shared B", "second edit");
    t2.affected_files = vec!["./src/app.rs".to_string()];
    t2.sandbox = SandboxPolicy::WorkspaceWrite;

    let validated = validate_plan(TaskPlan {
        plan_id: uuid::Uuid::new_v4(),
        goal: "Conflicting writers serialized by RTOS locks".to_string(),
        requirements: Vec::new(),
        constraints: Vec::new(),
        tasks: vec![t1, t2],
        created_at: chrono::Utc::now(),
    })
    .unwrap();

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let report = runtime
        .execute_plan_with(
            &validated,
            tmp.path().to_path_buf(),
            SchedulerConfig {
                max_concurrency: 2,
                default_max_retries: 0,
                default_timeout_secs: Some(30),
                enforce_resource_locks: true,
                ..SchedulerConfig::default()
            },
            PlanRunOptions {
                use_worktrees: false,
                max_per_agent: None,
                conversation_mode: false,
                observer: Some(tx),
                ..PlanRunOptions::default()
            },
            CancellationToken::new(),
        )
        .await
        .expect("plan executes");

    assert!(report.succeeded, "{report:?}");
    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }

    let a1_finished = events
        .iter()
        .position(|e| matches!(e, SchedulerEvent::TaskFinished { record } if record.task_id == "a1"))
        .expect("a1 finished");
    let a2_started = events
        .iter()
        .position(|e| matches!(e, SchedulerEvent::TaskAttemptStarted { task_id, .. } if task_id == "a2"))
        .expect("a2 started");
    assert!(
        a1_finished < a2_started,
        "overlapping writer a2 must wait until a1 releases src/app.rs lock: {events:?}"
    );
}

fn create_mock_gemini_dag_writer(dir: &Path) -> PathBuf {
    let unix = r#"
if [ "$1" = "--version" ]; then echo "gemini 0.9.0-mock"; exit 0; fi
PROMPT="$(cat)"
if echo "$PROMPT" | grep -q 'Task \[a\]'; then
  echo "from-a" > alpha.txt
  MSG="wrote alpha.txt"
elif echo "$PROMPT" | grep -q 'Task \[b\]'; then
  echo "from-b" > beta.txt
  MSG="wrote beta.txt"
elif echo "$PROMPT" | grep -q 'Task \[c\]'; then
  if [ ! -f alpha.txt ] || [ ! -f beta.txt ]; then
    echo "missing upstream files" >&2
    exit 1
  fi
  cat alpha.txt beta.txt > combined.txt
  MSG="combined upstream files"
else
  MSG="noop"
fi
echo '{"type":"init","session_id":"gemini-dag-1","model":"gemini-2.5-pro"}'
echo "{\"type\":\"message\",\"role\":\"assistant\",\"content\":\"$MSG\",\"delta\":false}"
echo '{"type":"result","status":"success","stats":{"input_tokens":10,"output_tokens":5,"duration_ms":20}}'
"#;
    let win = r#"
if "%~1"=="--version" (echo gemini 0.9.0-mock & exit /b 0)
powershell -NoProfile -Command "$p = [Console]::In.ReadToEnd(); if ($p -like '*Task `[a`]*') { Set-Content -Path 'alpha.txt' -Value 'from-a' } elseif ($p -like '*Task `[b`]*') { Set-Content -Path 'beta.txt' -Value 'from-b' } elseif ($p -like '*Task `[c`]*') { if (-not (Test-Path 'alpha.txt') -or -not (Test-Path 'beta.txt')) { [Console]::Error.WriteLine('missing upstream files'); exit 1 }; ((Get-Content 'alpha.txt') + '+' + (Get-Content 'beta.txt')) | Set-Content -Path 'combined.txt' }"
if errorlevel 1 exit /b 1
echo {"type":"init","session_id":"gemini-dag-1","model":"gemini-2.5-pro"}
echo {"type":"message","role":"assistant","content":"dag task ok","delta":false}
echo {"type":"result","status":"success","stats":{"input_tokens":10,"output_tokens":5,"duration_ms":20}}
"#;
    write_mock_script(dir, "mock-gemini-dag-writer", unix, win)
}

#[tokio::test]
async fn regression_worktree_propagates_files_across_dependent_tasks() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo_with_commit(&repo);

    let storage = tmp.path().join(".orchestra");
    let runtime = runtime_with_gemini(&storage, create_mock_gemini_dag_writer(tmp.path()));

    // Parallel wave: `a` creates alpha.txt and `b` creates beta.txt.
    // Downstream `c` depends on BOTH `a` and `b` and fails if either file is absent!
    let validated = orchestra_planner::parse_and_validate_plan(
        r#"{
            "goal": "Propagate files across isolated worktrees",
            "requirements": [],
            "constraints": [],
            "tasks": [
                {"id": "a", "title": "Create alpha", "description": "create alpha.txt", "task_kind": "coding", "dependencies": [], "affected_files": ["alpha.txt"], "priority": "normal"},
                {"id": "b", "title": "Create beta", "description": "create beta.txt", "task_kind": "coding", "dependencies": [], "affected_files": ["beta.txt"], "priority": "normal"},
                {"id": "c", "title": "Combine both", "description": "read alpha.txt and beta.txt into combined.txt", "task_kind": "coding", "dependencies": ["a", "b"], "affected_files": ["combined.txt"], "priority": "normal"}
            ]
        }"#,
    )
    .expect("valid diamond plan");

    let report = runtime
        .execute_plan(
            &validated,
            repo.clone(),
            SchedulerConfig {
                max_concurrency: 2,
                default_max_retries: 0,
                default_timeout_secs: Some(30),
                failure_policy: FailurePolicy::FailFast,
                max_backoff_ms: Some(10),
                ..SchedulerConfig::default()
            },
            true,
            CancellationToken::new(),
        )
        .await
        .expect("plan runs");

    assert!(report.succeeded, "A+B -> C must propagate files cleanly: {report:?}");
    let task_c = report.tasks.iter().find(|t| t.task_id == "c").unwrap();
    let wt_c = task_c.worktree.as_ref().expect("worktree kept for C");
    assert!(wt_c.join("alpha.txt").is_file(), "alpha.txt inherited by C");
    assert!(wt_c.join("beta.txt").is_file(), "beta.txt inherited by C");
    let combined = fs::read_to_string(wt_c.join("combined.txt")).expect("combined.txt created by C");
    assert!(combined.contains("from-a") && combined.contains("from-b"), "{combined}");
    assert!(task_c.result_commit.is_some(), "snapshot commit recorded for C");
    assert!(!repo.join("combined.txt").exists(), "source repo stays untouched until applied");

    // Explicitly apply C's snapshot commit to the user's repo.
    let sha_c = task_c.result_commit.as_deref().unwrap();
    runtime
        .worktrees()
        .unwrap()
        .apply_commit_to_repo(&repo, sha_c)
        .expect("apply snapshot cleanly");
    assert!(repo.join("combined.txt").is_file(), "combined.txt applied to source repo");
}

#[tokio::test]
async fn regression_worktree_scope_gate_rejects_edits_outside_affected_files() {
    let tmp = tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo_with_commit(&repo);

    let storage = tmp.path().join(".orchestra");
    // `create_mock_gemini_writer` always writes `agent-output.txt`,
    // but this task only declares `affected_files: ["declared-only.txt"]`.
    let runtime = runtime_with_gemini(&storage, create_mock_gemini_writer(tmp.path()));

    let validated = orchestra_planner::parse_and_validate_plan(
        r#"{
            "goal": "Reject out-of-scope edits",
            "requirements": [],
            "constraints": [],
            "tasks": [
                {"id": "t1", "title": "Scoped edit", "description": "only touch declared-only.txt", "task_kind": "coding", "dependencies": [], "affected_files": ["declared-only.txt"], "priority": "normal"},
                {"id": "t2", "title": "Downstream", "description": "must be skipped", "task_kind": "coding", "dependencies": ["t1"], "affected_files": [], "priority": "normal"}
            ]
        }"#,
    )
    .unwrap();

    let report = runtime
        .execute_plan(
            &validated,
            repo.clone(),
            SchedulerConfig {
                max_concurrency: 1,
                default_max_retries: 0,
                default_timeout_secs: Some(30),
                failure_policy: FailurePolicy::ContinueIndependent,
                max_backoff_ms: Some(10),
                ..SchedulerConfig::default()
            },
            true,
            CancellationToken::new(),
        )
        .await
        .expect("plan returns report");

    assert!(!report.succeeded, "out-of-scope edit must fail the task");
    let t1 = &report.tasks[0];
    assert_eq!(t1.state, ScheduledTaskState::Failed);
    let err = t1.error.as_deref().unwrap_or("");
    assert!(
        err.contains("outside declared affected_files") && err.contains("agent-output.txt"),
        "error must explain the scope violation: {err}"
    );
    assert_eq!(report.tasks[1].state, ScheduledTaskState::Skipped);
    assert!(!repo.join("agent-output.txt").exists(), "source repo untouched");
}

#[tokio::test]
async fn regression_policy_approval_handler_enforces_live_write_scope() {
    let tmp = tempdir().unwrap();
    let workspace = tmp.path().join("ws");
    fs::create_dir_all(&workspace).unwrap();
    let capture = tmp.path().join("scope_capture.jsonl");

    // Mock app-server requests approval for:
    //   1) `allowed.txt` (in scope -> must be accepted)
    //   2) `unauthorized.txt` (inside workspace, but outside `allowed_write_paths` -> must be declined!)
    let mut steps = app_server_handshake();
    steps.extend([
        Step::Recv, // turn/start
        Step::Send(r#"{"id":3,"result":{"turn":{"id":"turn-1","status":"inProgress"}}}"#),
        Step::Send(
            r#"{"method":"item/started","params":{"threadId":"thr-1","turnId":"turn-1","startedAtMs":0,"item":{"type":"fileChange","id":"fc-ok","status":"inProgress","changes":[{"path":"allowed.txt","kind":{"type":"update","move_path":null},"diff":""}]}}}"#,
        ),
        Step::Send(
            r#"{"id":"srv-ok","method":"item/fileChange/requestApproval","params":{"threadId":"thr-1","turnId":"turn-1","itemId":"fc-ok","startedAtMs":0}}"#,
        ),
        Step::Recv, // must be accept!
        Step::Send(
            r#"{"method":"item/started","params":{"threadId":"thr-1","turnId":"turn-1","startedAtMs":0,"item":{"type":"fileChange","id":"fc-bad","status":"inProgress","changes":[{"path":"unauthorized.txt","kind":{"type":"update","move_path":null},"diff":""}]}}}"#,
        ),
        Step::Send(
            r#"{"id":"srv-scope","method":"item/fileChange/requestApproval","params":{"threadId":"thr-1","turnId":"turn-1","itemId":"fc-bad","startedAtMs":0}}"#,
        ),
        Step::Recv, // must be decline!
        Step::Send(
            r#"{"method":"item/completed","params":{"threadId":"thr-1","turnId":"turn-1","completedAtMs":0,"item":{"type":"agentMessage","id":"msg-1","text":"Blocked"}}}"#,
        ),
        Step::Send(
            r#"{"method":"turn/completed","params":{"threadId":"thr-1","turnId":"turn-1","turn":{"id":"turn-1","status":"completed","error":null}}}"#,
        ),
    ]);
    let mock_bin = create_mock_app_server(tmp.path(), "mock-scope-server", &capture, &steps);

    let storage = tmp.path().join(".orchestra").join("sessions");
    let mut runtime = OrchestraRuntime::empty(Some(storage), RouterConfig::default()).unwrap();
    let adapter = CodexAdapter::with_binary(mock_bin).with_app_server(runtime.approval_handler());
    runtime.register_backend(Arc::new(adapter));

    let mut req = RunTaskRequest::new("Attempt in-scope and out-of-scope edits", workspace);
    req.forced_agent = Some(AgentKind::Codex);
    req.sandbox = SandboxPolicy::WorkspaceWrite;
    req.allowed_write_paths = Some(vec!["allowed.txt".to_string()]);

    let outcome = runtime
        .execute(req, CancellationToken::new())
        .await
        .expect("turn completes");
    assert_eq!(outcome.result.final_text, "Blocked");

    let sent = read_capture(&capture);
    let decision = |id: &str| {
        sent.iter()
            .find(|m| m["id"] == id)
            .map(|m| m["result"]["decision"].clone())
    };
    assert_eq!(
        decision("srv-ok"),
        Some(serde_json::json!("accept")),
        "in-scope file change must be accepted: {sent:?}"
    );
    assert_eq!(
        decision("srv-scope"),
        Some(serde_json::json!("decline")),
        "live approval handler must decline out-of-scope file change before disk write: {sent:?}"
    );

    let audit = fs::read_to_string(tmp.path().join(".orchestra").join("audit.jsonl")).unwrap();
    assert!(
        audit.contains("approve_file_change") && audit.contains("outside task affected_files scope"),
        "{audit}"
    );
}
