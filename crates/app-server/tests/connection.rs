use futures::future::BoxFuture;
use orchestra_agent_api::{
    AgentBackend, AgentCapabilities, AgentError, AuthStatus, CliAvailability, CreateSessionRequest,
    LoginInstruction, ReasoningEffort, SandboxPolicy, SessionHandle, TaskExecutionRequest,
    TaskExecutionResult,
};
use orchestra_agent_codex::CodexAdapter;
use orchestra_events::{AgentEvent, AgentKind};
use orchestra_protocol::{MAX_FRAME_BYTES, PROTOCOL_VERSION};
use orchestra_router::RouterConfig;
use orchestra_runtime::OrchestraRuntime;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct RecordedRequest {
    model: Option<String>,
    effort: Option<ReasoningEffort>,
    sandbox: Option<SandboxPolicy>,
}

struct MockBackend {
    base: CodexAdapter,
    workspace: PathBuf,
    cancelled: Arc<AtomicBool>,
    allow_write: bool,
    recorded: Arc<Mutex<Vec<RecordedRequest>>>,
}

impl AgentBackend for MockBackend {
    fn kind(&self) -> AgentKind {
        AgentKind::Codex
    }
    fn display_name(&self) -> &str {
        "Fixture Codex"
    }
    fn detect(&self) -> BoxFuture<'_, Result<CliAvailability, AgentError>> {
        Box::pin(async {
            Ok(CliAvailability {
                installed: true,
                binary_path: None,
                version: Some("fixture".into()),
                details: None,
            })
        })
    }
    fn auth_status(&self) -> BoxFuture<'_, Result<AuthStatus, AgentError>> {
        Box::pin(async {
            Ok(AuthStatus::Authenticated {
                method: None,
                account: Some("must-not-be-exposed".into()),
            })
        })
    }
    fn login_instruction(&self) -> LoginInstruction {
        self.base.login_instruction()
    }
    fn capabilities(&self) -> AgentCapabilities {
        self.base.capabilities()
    }
    fn create_session(
        &self,
        req: CreateSessionRequest,
    ) -> BoxFuture<'_, Result<SessionHandle, AgentError>> {
        self.base.create_session(req)
    }
    fn resume_session(
        &self,
        id: &str,
        cwd: PathBuf,
    ) -> BoxFuture<'_, Result<SessionHandle, AgentError>> {
        self.base.resume_session(id, cwd)
    }
    fn execute_task(
        &self,
        req: TaskExecutionRequest,
        tx: mpsc::Sender<AgentEvent>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<TaskExecutionResult, AgentError>> {
        let cancelled = self.cancelled.clone();
        let allow_write = self.allow_write;
        let recorded = self.recorded.clone();
        Box::pin(async move {
            assert_eq!(req.working_dir, self.workspace);
            if !allow_write {
                assert_eq!(req.sandbox, SandboxPolicy::ReadOnly);
            }
            recorded.lock().unwrap().push(RecordedRequest {
                model: req.model.clone(),
                effort: req.reasoning_effort,
                sandbox: Some(req.sandbox),
            });
            if req.prompt.contains("\"tasks\"") && req.prompt.contains("\"goal\"") {
                let plan_json = json!({
                    "goal": "Implementar feature",
                    "tasks": [
                        {"id": "a", "title": "API", "description": "Diseñar API", "dependencies": [], "affected_files": ["src/api.rs"], "sandbox": "read-only"},
                        {"id": "b", "title": "UI", "description": "Diseñar UI", "dependencies": [], "affected_files": ["src/ui.rs"], "sandbox": "read-only"},
                        {"id": "c", "title": "Integración", "description": "Unir API y UI", "dependencies": ["a", "b"], "affected_files": ["src/main.rs"], "sandbox": "read-only"}
                    ]
                })
                .to_string();
                return Ok(TaskExecutionResult {
                    task_id: req.task_id,
                    agent: AgentKind::Codex,
                    provider_session_id: None,
                    final_text: plan_json,
                    usage: None,
                    duration_ms: 1,
                    exit_code: 0,
                    rate_limited: false,
                    cancelled: false,
                });
            }
            tx.send(AgentEvent::TextDelta {
                text: "acción 🦀".into(),
            })
            .await
            .unwrap();
            if req.prompt == "burst" {
                for _ in 0..6000 {
                    tx.send(AgentEvent::TextDelta { text: "x".into() })
                        .await
                        .unwrap();
                }
            }
            if req.prompt == "slow" {
                cancel.cancelled().await;
                cancelled.store(true, Ordering::SeqCst);
                return Err(AgentError::Cancelled {
                    agent: AgentKind::Codex,
                });
            }
            Ok(TaskExecutionResult {
                task_id: req.task_id,
                agent: AgentKind::Codex,
                provider_session_id: None,
                final_text: "acción 🦀 completa".into(),
                usage: None,
                duration_ms: 1,
                exit_code: 0,
                rate_limited: false,
                cancelled: false,
            })
        })
    }
}

type Reader = BufReader<ReadHalf<DuplexStream>>;
type ServerHandle = tokio::task::JoinHandle<std::io::Result<()>>;
type RecordedRequests = Arc<Mutex<Vec<RecordedRequest>>>;

async fn send(writer: &mut WriteHalf<DuplexStream>, id: u32, method: &str, params: Value) {
    writer
        .write_all(
            format!(
                "{}\n",
                json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
            )
            .as_bytes(),
        )
        .await
        .unwrap();
}

async fn receive(reader: &mut Reader) -> Value {
    let mut line = String::new();
    let n = tokio::time::timeout(Duration::from_secs(3), reader.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    assert!(n > 0, "server closed unexpectedly");
    serde_json::from_str(&line).unwrap()
}

async fn response(reader: &mut Reader, id: u32) -> Value {
    loop {
        let msg = receive(reader).await;
        if msg["id"] == id {
            return msg;
        }
    }
}

fn launch_with(
    workspace: PathBuf,
    cancelled: Arc<AtomicBool>,
    allow_write: bool,
) -> (Reader, WriteHalf<DuplexStream>, ServerHandle, RecordedRequests) {
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let mut runtime = OrchestraRuntime::empty(None, RouterConfig::default()).unwrap();
    runtime.register_backend(Arc::new(MockBackend {
        base: CodexAdapter::new(),
        workspace: workspace.clone(),
        cancelled,
        allow_write,
        recorded: recorded.clone(),
    }));
    let (client, server) = tokio::io::duplex(128);
    let (read, write) = tokio::io::split(client);
    let (server_read, server_write) = tokio::io::split(server);
    let task = tokio::spawn(orchestra_app_server::serve(
        Arc::new(runtime),
        workspace,
        BufReader::new(server_read),
        server_write,
    ));
    (BufReader::new(read), write, task, recorded)
}

fn launch(
    workspace: PathBuf,
    cancelled: Arc<AtomicBool>,
) -> (
    Reader,
    WriteHalf<DuplexStream>,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let (r, w, t, _) = launch_with(workspace, cancelled, false);
    (r, w, t)
}

async fn initialize(reader: &mut Reader, writer: &mut WriteHalf<DuplexStream>) {
    send(
        writer,
        1,
        "initialize",
        json!({"protocol_version":PROTOCOL_VERSION}),
    )
    .await;
    assert_eq!(
        response(reader, 1).await["result"]["protocol_version"],
        PROTOCOL_VERSION
    );
}

#[tokio::test]
async fn validates_protocol_permissions_and_recovers_after_bad_input() {
    let temp = tempfile::tempdir().unwrap();
    let (mut read, mut write, server) = launch(temp.path().canonicalize().unwrap(), Arc::default());
    send(&mut write, 0, "agents/list", json!({})).await;
    assert_eq!(response(&mut read, 0).await["error"]["code"], -32000);
    write.write_all(b"bad json\n").await.unwrap();
    assert_eq!(receive(&mut read).await["error"]["code"], -32700);
    send(&mut write, 0, "initialize", json!({"protocol_version":999})).await;
    assert_eq!(response(&mut read, 0).await["error"]["code"], -32602);
    initialize(&mut read, &mut write).await;
    send(&mut write, 2, "agents/list", json!({})).await;
    let diagnostics = response(&mut read, 2).await;
    assert_eq!(diagnostics["result"][0]["agent"], "codex");
    assert!(!diagnostics.to_string().contains("must-not-be-exposed"));
    for (id, params) in [
        (3, json!({"prompt":"x","sandbox":"full-access"})),
        (4, json!({"prompt":"x","working_dir":"/another/project"})),
        (5, json!({"prompt":"   "})),
        (6, json!({"prompt":"x","agent":"invalid"})),
    ] {
        send(&mut write, id, "tasks/start", params).await;
        assert_eq!(response(&mut read, id).await["error"]["code"], -32602);
    }
    send(&mut write, 7, "unknown", json!({})).await;
    assert_eq!(response(&mut read, 7).await["error"]["code"], -32601);
    write.shutdown().await.unwrap();
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn streams_unicode_before_final_result_and_can_run_again() {
    let temp = tempfile::tempdir().unwrap();
    let (mut read, mut write, server) = launch(temp.path().canonicalize().unwrap(), Arc::default());
    initialize(&mut read, &mut write).await;
    for id in [2, 3] {
        send(&mut write, id, "tasks/start", json!({"prompt":"review"})).await;
        let started = response(&mut read, id).await;
        let run_id = &started["result"]["run_id"];
        let text = receive(&mut read).await;
        assert_eq!(text["params"]["run_id"], *run_id);
        assert_eq!(text["params"]["text"], "acción 🦀");
        let finished = receive(&mut read).await;
        assert_eq!(finished["params"]["type"], "finished");
        assert_eq!(finished["params"]["text"], "acción 🦀 completa");
        assert!(finished["params"]["session_id"].is_string());
    }
    write.shutdown().await.unwrap();
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn prevents_overlap_and_cancels_the_exact_run() {
    let temp = tempfile::tempdir().unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let (mut read, mut write, server) =
        launch(temp.path().canonicalize().unwrap(), cancelled.clone());
    initialize(&mut read, &mut write).await;
    send(
        &mut write,
        2,
        "tasks/start",
        json!({"prompt":"slow","agent":"codex"}),
    )
    .await;
    let started = response(&mut read, 2).await;
    receive(&mut read).await;
    send(&mut write, 3, "tasks/start", json!({"prompt":"another"})).await;
    assert_eq!(response(&mut read, 3).await["error"]["code"], -32001);
    send(
        &mut write,
        4,
        "tasks/cancel",
        json!({"run_id":uuid::Uuid::new_v4().to_string()}),
    )
    .await;
    assert_eq!(response(&mut read, 4).await["result"]["cancelled"], false);
    send(
        &mut write,
        5,
        "tasks/cancel",
        json!({"run_id":started["result"]["run_id"]}),
    )
    .await;
    assert_eq!(response(&mut read, 5).await["result"]["cancelled"], true);
    assert!(receive(&mut read).await["params"]["error"].is_string());
    assert!(cancelled.load(Ordering::SeqCst));
    write.shutdown().await.unwrap();
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn closing_the_connection_waits_for_task_cancellation() {
    let temp = tempfile::tempdir().unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let (mut read, mut write, server) =
        launch(temp.path().canonicalize().unwrap(), cancelled.clone());
    initialize(&mut read, &mut write).await;
    send(&mut write, 2, "tasks/start", json!({"prompt":"slow"})).await;
    response(&mut read, 2).await;
    receive(&mut read).await;
    write.shutdown().await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(cancelled.load(Ordering::SeqCst));
}

#[tokio::test]
async fn closes_connection_on_oversized_input_without_running_anything() {
    let temp = tempfile::tempdir().unwrap();
    let (mut read, mut write, server) = launch(temp.path().canonicalize().unwrap(), Arc::default());
    write
        .write_all(&vec![b'x'; MAX_FRAME_BYTES + 1])
        .await
        .unwrap();
    assert_eq!(receive(&mut read).await["error"]["code"], -32600);
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_slow_reader_is_notified_of_lost_deltas_and_gets_the_final_text() {
    let temp = tempfile::tempdir().unwrap();
    let (mut read, mut write, server) = launch(temp.path().canonicalize().unwrap(), Arc::default());
    initialize(&mut read, &mut write).await;
    send(&mut write, 2, "tasks/start", json!({"prompt":"burst"})).await;
    response(&mut read, 2).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut warned = false;
    loop {
        let notice = receive(&mut read).await;
        warned |= notice["params"]["type"] == "status";
        if notice["params"]["type"] == "finished" {
            assert_eq!(notice["params"]["text"], "acción 🦀 completa");
            break;
        }
    }
    assert!(warned);
    write.shutdown().await.unwrap();
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn forwards_model_effort_and_sandbox_on_tasks_start() {
    let temp = tempfile::tempdir().unwrap();
    let (mut read, mut write, server, recorded) =
        launch_with(temp.path().canonicalize().unwrap(), Arc::default(), true);
    initialize(&mut read, &mut write).await;
    send(
        &mut write,
        2,
        "tasks/start",
        json!({
            "prompt": "analiza",
            "agent": "codex",
            "model": "gpt-5.3-codex",
            "effort": "high",
            "sandbox": "workspace-write"
        }),
    )
    .await;
    response(&mut read, 2).await;
    loop {
        let notice = receive(&mut read).await;
        if notice["params"]["type"] == "finished" {
            break;
        }
    }
    {
        let reqs = recorded.lock().unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].model.as_deref(), Some("gpt-5.3-codex"));
        assert_eq!(reqs[0].effort, Some(ReasoningEffort::High));
        assert_eq!(reqs[0].sandbox, Some(SandboxPolicy::WorkspaceWrite));
    }
    write.shutdown().await.unwrap();
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn agora_start_deliberates_read_only_and_emits_synthesis() {
    let temp = tempfile::tempdir().unwrap();
    let (mut read, mut write, server, recorded) =
        launch_with(temp.path().canonicalize().unwrap(), Arc::default(), false);
    initialize(&mut read, &mut write).await;
    send(
        &mut write,
        2,
        "agora/start",
        json!({"prompt": "Diseñar caché", "rounds": 1, "effort": "medium"}),
    )
    .await;
    let started = response(&mut read, 2).await;
    assert!(started["result"]["run_id"].is_string());

    let mut saw_agora = false;
    loop {
        let notice = receive(&mut read).await;
        if notice["params"]["type"] == "agora_completed" {
            saw_agora = true;
            assert_eq!(notice["params"]["proposal"], "Diseñar caché");
            assert_eq!(notice["params"]["synthesis"], "acción 🦀 completa");
            assert!(!notice["params"]["rounds"].as_array().unwrap().is_empty());
        }
        if notice["params"]["type"] == "finished" {
            assert_eq!(notice["params"]["text"], "acción 🦀 completa");
            break;
        }
    }
    assert!(saw_agora);
    assert!(
        recorded
            .lock()
            .unwrap()
            .iter()
            .all(|r| r.sandbox == Some(SandboxPolicy::ReadOnly))
    );
    write.shutdown().await.unwrap();
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn plan_start_emits_graph_nodes_and_updates() {
    let temp = tempfile::tempdir().unwrap();
    let (mut read, mut write, server, _) =
        launch_with(temp.path().canonicalize().unwrap(), Arc::default(), false);
    initialize(&mut read, &mut write).await;
    send(
        &mut write,
        2,
        "plan/start",
        json!({
            "prompt": "Implementar feature",
            "sandbox": "read-only",
            "use_worktrees": false,
            "effort": "low"
        }),
    )
    .await;
    let started = response(&mut read, 2).await;
    assert!(started["result"]["run_id"].is_string());

    let mut saw_graph_started = false;
    let mut completed_nodes = Vec::new();
    loop {
        let notice = receive(&mut read).await;
        match notice["params"]["type"].as_str() {
            Some("graph_started") => {
                saw_graph_started = true;
                let nodes = notice["params"]["nodes"].as_array().unwrap();
                assert_eq!(nodes.len(), 3);
                assert_eq!(nodes[2]["dependencies"], json!(["a", "b"]));
                assert_eq!(nodes[2]["wave"], 1);
            }
            Some("graph_node_updated") => {
                if notice["params"]["state"] == "completed" {
                    completed_nodes.push(notice["params"]["node_id"].as_str().unwrap().to_string());
                }
            }
            Some("finished") => {
                assert!(notice["params"]["error"].is_null());
                break;
            }
            _ => {}
        }
    }
    assert!(saw_graph_started);
    completed_nodes.sort();
    assert_eq!(completed_nodes, vec!["a", "b", "c"]);
    write.shutdown().await.unwrap();
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn auto_mode_escalates_to_graph_and_shares_session_with_agora() {
    let temp = tempfile::tempdir().unwrap();
    let (mut read, mut write, server, _) =
        launch_with(temp.path().canonicalize().unwrap(), Arc::default(), false);
    initialize(&mut read, &mut write).await;

    send(
        &mut write,
        2,
        "tasks/start",
        json!({
            "prompt": "Implementa API y UI en paralelo",
            "mode": "auto",
            "sandbox": "read-only",
            "use_worktrees": false
        }),
    )
    .await;
    response(&mut read, 2).await;

    let mut saw_graph = false;
    let shared_session = loop {
        let notice = receive(&mut read).await;
        if notice["params"]["type"] == "graph_started" {
            saw_graph = true;
        }
        if notice["params"]["type"] == "finished" {
            assert!(notice["params"]["error"].is_null());
            break notice["params"]["session_id"].as_str().map(str::to_string);
        }
    };
    assert!(saw_graph);
    let sid = shared_session.expect("auto graph must persist and return session_id");

    // Continue the exact same session_id in Ágora (strictly read-only).
    send(
        &mut write,
        3,
        "agora/start",
        json!({
            "prompt": "Debate la arquitectura resultante",
            "rounds": 1,
            "session_id": sid
        }),
    )
    .await;
    response(&mut read, 3).await;
    loop {
        let notice = receive(&mut read).await;
        if notice["params"]["type"] == "finished" {
            assert_eq!(notice["params"]["session_id"].as_str(), Some(sid.as_str()));
            break;
        }
    }

    write.shutdown().await.unwrap();
    server.await.unwrap().unwrap();
}
