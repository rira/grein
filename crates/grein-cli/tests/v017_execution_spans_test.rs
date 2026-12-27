use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpPermissionOption, AcpSessionCapabilities, AcpSessionInfo,
    AcpSpawnConfig, AcpUsage, AgentDriver, AgentDriverError, AgentDriverFactory, DriverEvent,
};
use grein_cli::bootstrap::{engine_deps_for_storage, open_engine};
use grein_cli::daemon::run_daemon_with_engine;
use grein_cli::engine::{
    dispatch_json_rpc, AgentTurnPort, GreinEngine, InProcessEngine, PermissionDecisionPayload,
    RegisteredAgentProvider, ShellUseCasePort, ThreadUseCasePort, UnixSocketEngineClient,
};
use grein_cli::subagent_watch::NoopSubagentObserver;
use grein_core::port::dto::{
    EngineStreamEvent, PermissionDecisionScope, SpanKind, SpanPhase, DEFAULT_MAX_TRACE_TURNS,
};
use grein_core::storage::sqlite::SqliteStorage;
use serde_json::{json, Value};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, Notify};
use tokio::time::timeout;

#[derive(Clone, Copy)]
enum StubScenario {
    FullTurn,
    CancelWait,
    FastTurn,
}

struct SpanTestDriver {
    running: AtomicBool,
    subscribers: Mutex<HashMap<String, mpsc::UnboundedSender<DriverEvent>>>,
    scenario: StubScenario,
    perm_responded: Arc<Notify>,
    cancel_notified: Arc<Notify>,
    turn_counter: AtomicUsize,
}

impl SpanTestDriver {
    fn new(scenario: StubScenario) -> Self {
        Self {
            running: AtomicBool::new(true),
            subscribers: Mutex::new(HashMap::new()),
            scenario,
            perm_responded: Arc::new(Notify::new()),
            cancel_notified: Arc::new(Notify::new()),
            turn_counter: AtomicUsize::new(0),
        }
    }

    fn emit(&self, session_id: &str, ev: DriverEvent) {
        if let Some(tx) = self.subscribers.lock().unwrap().get(session_id) {
            let _ = tx.send(ev);
        }
    }
}

#[async_trait]
impl AgentDriver for SpanTestDriver {
    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult {
            protocol_version: 1,
            agent_name: Some("span-stub".into()),
            agent_version: Some("1.0".into()),
            supports_system_prompt_append: true,
            supports_image_prompts: false,
            load_session: false,
            session_capabilities: AcpSessionCapabilities::default(),
            mcp_capabilities: None,
            auth_method_ids: Vec::new(),
        })
    }

    async fn authenticate(&self, _method_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn new_session(
        &self,
        _cwd: &Path,
        _system_prompt_append: Option<&str>,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        Ok(AcpSessionInfo {
            session_id: "stub-sess-spans".into(),
            ..AcpSessionInfo::default()
        })
    }

    async fn send_prompt(
        &self,
        session_id: &str,
        _prompt: &str,
    ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, AgentDriverError> {
        Ok(self.subscribe_session(session_id))
    }

    async fn respond_permission(
        &self,
        _request_id: Value,
        _option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        self.perm_responded.notify_waiters();
        Ok(())
    }

    async fn cancel_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
        self.cancel_notified.notify_waiters();
        Ok(())
    }

    async fn close_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }

    fn subscribe_session(&self, session_id: &str) -> mpsc::UnboundedReceiver<DriverEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.subscribers
            .lock()
            .unwrap()
            .insert(session_id.to_string(), tx);
        rx
    }

    async fn submit_prompt(&self, session_id: &str, prompt: &str) -> Result<(), AgentDriverError> {
        let n = self.turn_counter.fetch_add(1, Ordering::SeqCst);
        match self.scenario {
            StubScenario::FullTurn => {
                self.emit(
                    session_id,
                    DriverEvent::ThoughtChunk {
                        session_id: session_id.into(),
                        text: "planning edits".into(),
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.into(),
                        tool_call_id: "tc-edit".into(),
                        name: "Edit".into(),
                        title: "Edit main".into(),
                        args: json!({}),
                        status: "running".into(),
                        kind: None,
                        claude_tool_name: Some("Edit".into()),
                        raw_input: Some(json!({"TargetFile": "src/main.rs"})),
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::PermissionRequested {
                        request_id: json!("p-edit"),
                        session_id: session_id.into(),
                        tool_call_id: "tc-edit".into(),
                        tool_name: "Edit".into(),
                        title: "Edit src/main.rs".into(),
                        args: json!({"TargetFile": "src/main.rs"}),
                        kind: None,
                        claude_tool_name: Some("Edit".into()),
                        options: vec![AcpPermissionOption {
                            option_id: "allow_once".into(),
                            name: "Allow once".into(),
                            kind: "allow_once".into(),
                        }],
                    },
                );
                self.perm_responded.notified().await;
                self.emit(
                    session_id,
                    DriverEvent::ToolCallUpdate {
                        session_id: session_id.into(),
                        tool_call_id: "tc-edit".into(),
                        name: "Edit".into(),
                        title: None,
                        status: "completed".into(),
                        output: "updated src/main.rs".into(),
                        kind: None,
                        claude_tool_name: Some("Edit".into()),
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.into(),
                        tool_call_id: "sa-1".into(),
                        name: "Agent".into(),
                        title: "Explorer".into(),
                        args: json!({"Role": "Explorer", "prompt": "check Cargo.toml"}),
                        status: "running".into(),
                        kind: None,
                        claude_tool_name: Some("Agent".into()),
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.into(),
                        tool_call_id: "child-read".into(),
                        name: "Read".into(),
                        title: "Read Cargo.toml".into(),
                        args: json!({"path": "Cargo.toml"}),
                        status: "running".into(),
                        kind: None,
                        claude_tool_name: Some("Read".into()),
                        raw_input: None,
                        parent_tool_use_id: Some("sa-1".into()),
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCallUpdate {
                        session_id: session_id.into(),
                        tool_call_id: "child-read".into(),
                        name: "Read".into(),
                        title: None,
                        status: "completed".into(),
                        output: "[package]".into(),
                        kind: None,
                        claude_tool_name: Some("Read".into()),
                        raw_input: None,
                        parent_tool_use_id: Some("sa-1".into()),
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCallUpdate {
                        session_id: session_id.into(),
                        tool_call_id: "sa-1".into(),
                        name: "Agent".into(),
                        title: None,
                        status: "completed".into(),
                        output: "explorer finished".into(),
                        kind: None,
                        claude_tool_name: Some("Agent".into()),
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::StreamChunk {
                        session_id: session_id.into(),
                        text: format!("done:{prompt}"),
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::PromptCompleted {
                        session_id: session_id.into(),
                        stop_reason: "end_turn".into(),
                        usage: Some(AcpUsage {
                            input_tokens: 200,
                            output_tokens: 80,
                            total_tokens: 280,
                            ..Default::default()
                        }),
                    },
                );
            }
            StubScenario::CancelWait => {
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.into(),
                        tool_call_id: "tc-hung".into(),
                        name: "Bash".into(),
                        title: "sleep".into(),
                        args: json!({"command": "sleep 60"}),
                        status: "running".into(),
                        kind: None,
                        claude_tool_name: Some("Bash".into()),
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::PermissionRequested {
                        request_id: json!("p-hung"),
                        session_id: session_id.into(),
                        tool_call_id: "tc-hung".into(),
                        tool_name: "Bash".into(),
                        title: "sleep 60".into(),
                        args: json!({}),
                        kind: None,
                        claude_tool_name: Some("Bash".into()),
                        options: Vec::new(),
                    },
                );
                self.cancel_notified.notified().await;
                self.emit(
                    session_id,
                    DriverEvent::PromptCompleted {
                        session_id: session_id.into(),
                        stop_reason: "cancelled".into(),
                        usage: None,
                    },
                );
            }
            StubScenario::FastTurn => {
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.into(),
                        tool_call_id: format!("tc-fast-{n}"),
                        name: "Read".into(),
                        title: "Read".into(),
                        args: json!({"path": "README.md"}),
                        status: "running".into(),
                        kind: None,
                        claude_tool_name: None,
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCallUpdate {
                        session_id: session_id.into(),
                        tool_call_id: format!("tc-fast-{n}"),
                        name: "Read".into(),
                        title: None,
                        status: "completed".into(),
                        output: "ok".into(),
                        kind: None,
                        claude_tool_name: None,
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::StreamChunk {
                        session_id: session_id.into(),
                        text: format!("ok-{n}"),
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::PromptCompleted {
                        session_id: session_id.into(),
                        stop_reason: "end_turn".into(),
                        usage: None,
                    },
                );
            }
        }
        Ok(())
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        self.running.store(false, Ordering::SeqCst);
        Ok(())
    }
}

struct SpanTestDriverFactory {
    driver: Arc<SpanTestDriver>,
}

#[async_trait]
impl AgentDriverFactory for SpanTestDriverFactory {
    async fn spawn(&self, _cfg: &AcpSpawnConfig) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.driver) as Arc<dyn AgentDriver>)
    }
}

fn build_file_engine(
    db_path: &Path,
    cwd: &Path,
    driver: Arc<SpanTestDriver>,
) -> Arc<InProcessEngine> {
    let storage = Arc::new(SqliteStorage::open(db_path).expect("open sqlite"));
    let provider = RegisteredAgentProvider {
        id: "stub".into(),
        plugin_id: "agent.stub".into(),
        display_name: "Stub".into(),
        kind: "acp".into(),
        available: true,
        executable: Some("/bin/stub".into()),
        args: Vec::new(),
        auth_method: None,
        install_hint: None,
        driver_factory: Arc::new(SpanTestDriverFactory { driver }),
        subagent_observer: Arc::new(NoopSubagentObserver::new()),
        quota_provider: None,
    };
    let mut deps = engine_deps_for_storage(storage, cwd.to_path_buf(), None);
    deps.providers = vec![provider];
    Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"))
}

#[tokio::test]
async fn captures_turn_tool_permission_subagent_spans_and_streams_updates() {
    let temp = tempfile::tempdir().expect("tempdir");
    let db_path = temp.path().join("session.db");
    let driver = Arc::new(SpanTestDriver::new(StubScenario::FullTurn));
    let engine = build_file_engine(&db_path, temp.path(), driver);
    let main = engine.ensure_main_thread().await.expect("main");

    let mut rx = engine.subscribe_tui_events();
    let eng_perm = Arc::clone(&engine);
    let tid_for_perm = main.thread_id.clone();
    let stream_task = tokio::spawn(async move {
        let mut saw_span_events = 0usize;
        while let Ok(Some(ev)) = timeout(Duration::from_secs(5), rx.recv()).await {
            match ev {
                EngineStreamEvent::ExecutionSpanUpdated { thread_id, .. }
                    if thread_id == tid_for_perm =>
                {
                    saw_span_events += 1;
                }
                EngineStreamEvent::PermissionRequested { request_id, .. } => {
                    eng_perm
                        .resolve_permission(PermissionDecisionPayload::with_option(
                            request_id,
                            true,
                            None,
                            Some(PermissionDecisionScope::Once),
                        ))
                        .await
                        .expect("resolve permission");
                }
                EngineStreamEvent::TurnCompleted { thread_id, .. } if thread_id == tid_for_perm => {
                    break;
                }
                _ => {}
            }
        }
        saw_span_events
    });

    engine
        .send_turn_for_thread(&main.thread_id, "edit main and explore")
        .await
        .expect("send_turn");
    let span_event_count = stream_task.await.expect("stream task");
    assert!(
        span_event_count >= 5,
        "expected streamed ExecutionSpanUpdated events"
    );

    let spans = engine
        .list_execution_spans(&main.thread_id)
        .await
        .expect("list_execution_spans");
    let turn = spans
        .iter()
        .find(|s| s.kind == SpanKind::Turn)
        .expect("turn span");
    assert_eq!(turn.phase, SpanPhase::Completed);
    assert_eq!(turn.input_tokens, Some(200));
    assert_eq!(turn.output_tokens, Some(80));

    let edit_tool = spans
        .iter()
        .find(|s| s.span_id == "tool:tc-edit")
        .expect("edit tool span");
    assert_eq!(
        edit_tool.parent_span_id.as_deref(),
        Some(turn.span_id.as_str())
    );
    assert_eq!(edit_tool.file_paths, vec!["src/main.rs".to_string()]);
    assert_eq!(edit_tool.phase, SpanPhase::Completed);
    assert_eq!(edit_tool.detail.as_deref(), Some("updated src/main.rs"));

    let perm = spans
        .iter()
        .find(|s| s.kind == SpanKind::WaitPermission)
        .expect("permission span");
    assert_eq!(perm.parent_span_id.as_deref(), Some("tool:tc-edit"));
    assert_eq!(perm.phase, SpanPhase::Completed);
    assert_eq!(perm.summary.as_deref(), Some("allowed (once)"));

    let subagent = spans
        .iter()
        .find(|s| s.span_id == "subagent:sa-1")
        .expect("subagent span");
    assert_eq!(subagent.name, "Explorer");
    assert_eq!(subagent.phase, SpanPhase::Completed);
    assert!(
        !spans.iter().any(|s| s.span_id == "tool:sa-1"),
        "subagent must not duplicate a top-level tool span"
    );
    assert!(
        spans
            .iter()
            .any(|s| s.kind == SpanKind::Tool
                && s.parent_span_id.as_deref() == Some("subagent:sa-1")),
        "expected child tool span nested under subagent:sa-1: {spans:?}"
    );

    engine.shutdown().await;
}

#[tokio::test]
async fn cancel_turn_auto_closes_open_tool_and_permission_spans() {
    let temp = tempfile::tempdir().expect("tempdir");
    let db_path = temp.path().join("cancel.db");
    let driver = Arc::new(SpanTestDriver::new(StubScenario::CancelWait));
    let engine = build_file_engine(&db_path, temp.path(), Arc::clone(&driver));
    let main = engine.ensure_main_thread().await.expect("main");
    let mut rx = engine.subscribe_tui_events();

    let eng_turn = Arc::clone(&engine);
    let tid = main.thread_id.clone();
    let turn_handle =
        tokio::spawn(async move { eng_turn.send_turn_for_thread(&tid, "run forever").await });

    timeout(Duration::from_secs(5), async {
        while let Some(ev) = rx.recv().await {
            if matches!(ev, EngineStreamEvent::PermissionRequested { .. }) {
                break;
            }
        }
    })
    .await
    .expect("listener processed PermissionRequested");

    engine
        .cancel_turn(&main.thread_id)
        .await
        .expect("cancel_turn");
    turn_handle
        .await
        .expect("join turn")
        .expect("cancelled turn resolves");

    let spans = engine
        .list_execution_spans(&main.thread_id)
        .await
        .expect("list_execution_spans");
    let turn = spans
        .iter()
        .find(|s| s.kind == SpanKind::Turn)
        .expect("turn span");
    assert_eq!(turn.phase, SpanPhase::Cancelled);
    assert!(
        spans
            .iter()
            .any(|s| s.kind == SpanKind::Phase && s.name == "Cancelling"),
        "expected Cancelling phase span: {spans:?}"
    );
    assert!(
        spans
            .iter()
            .any(|s| s.span_id == "tool:tc-hung" && s.phase.is_terminal()),
        "open tool span must auto-close on cancel"
    );
    assert!(
        spans
            .iter()
            .any(|s| s.kind == SpanKind::WaitPermission && s.phase.is_terminal()),
        "open permission span must auto-close on cancel"
    );
    assert!(spans.iter().all(|s| s.phase.is_terminal()));

    engine.shutdown().await;
}

#[tokio::test]
async fn persists_and_caps_turns_across_reopen_and_serves_unix_socket_rpc() {
    let temp = tempfile::tempdir().expect("tempdir");
    let db_path = temp.path().join("reopen.db");
    let sock_path = temp.path().join("daemon.sock");

    let driver = Arc::new(SpanTestDriver::new(StubScenario::FastTurn));
    let engine = build_file_engine(&db_path, temp.path(), driver);
    let main = engine.ensure_main_thread().await.expect("main");

    let total_turns = DEFAULT_MAX_TRACE_TURNS + 5;
    for i in 0..total_turns {
        engine
            .send_turn_for_thread(&main.thread_id, &format!("turn-{i}"))
            .await
            .expect("fast turn");
    }
    engine
        .run_shell_command(&main.thread_id, "printf 'span-shell'")
        .await
        .expect("shell");
    engine.shutdown().await;
    drop(engine);

    let reopened = Arc::new(open_engine(&db_path).expect("reopen engine"));
    let reopened_spans = reopened
        .list_execution_spans(&main.thread_id)
        .await
        .expect("reopened spans");
    let turn_count = reopened_spans
        .iter()
        .filter(|s| s.kind == SpanKind::Turn)
        .count();
    assert!(
        turn_count <= DEFAULT_MAX_TRACE_TURNS,
        "expected <= {DEFAULT_MAX_TRACE_TURNS} persisted turns, got {turn_count}"
    );
    assert!(
        turn_count >= DEFAULT_MAX_TRACE_TURNS - 1,
        "expected ~{DEFAULT_MAX_TRACE_TURNS} retained turns (with shell trace), got {turn_count}"
    );
    assert!(
        reopened_spans
            .iter()
            .any(|s| s.kind == SpanKind::Shell && s.exit_code == Some(0)),
        "expected persisted shell span after reopen"
    );

    // Direct JSON-RPC validation
    let bad_resp: Value = serde_json::from_str(
        &dispatch_json_rpc(
            reopened.as_ref(),
            r#"{"jsonrpc":"2.0","id":1,"method":"session.execution_spans","params":{"thread_id":"   "}}"#,
        )
        .await,
    )
    .expect("json");
    assert_eq!(bad_resp["error"]["code"], -32602);

    // Unix socket JSON-RPC roundtrip via UnixSocketEngineClient
    let sock_clone = sock_path.clone();
    let dyn_engine: Arc<dyn GreinEngine> = Arc::clone(&reopened) as Arc<dyn GreinEngine>;
    let server = tokio::spawn(async move {
        let _ = run_daemon_with_engine(sock_clone, dyn_engine).await;
    });
    for _ in 0..50 {
        if sock_path.exists() && UnixStream::connect(&sock_path).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let client = UnixSocketEngineClient::connect(&sock_path)
        .await
        .expect("connect socket client");
    let rpc_spans = client
        .list_execution_spans(&main.thread_id)
        .await
        .expect("session.execution_spans over socket");
    assert_eq!(rpc_spans, reopened_spans);

    server.abort();
    reopened.shutdown().await;
}
