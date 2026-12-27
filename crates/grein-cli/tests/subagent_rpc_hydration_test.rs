use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpSessionInfo, AcpSpawnConfig, AgentDriver, AgentDriverError,
    AgentDriverFactory, DriverEvent,
};
use grein_cli::bootstrap::adapter::{EngineClientPort, InitialSessionMode};
use grein_cli::bootstrap::engine_deps_for_storage;
use grein_cli::connect_to_daemon;
use grein_cli::daemon::run_daemon_with_engine;
use grein_cli::engine::{
    AcpBackendConfig, AgentTurnPort, InProcessEngine, ThreadUseCasePort, UnixSocketEngineClient,
};
use grein_cli::subagent_watch::{AntigravityBrainObserver, SubagentObserverPort};
use grein_core::port::dto::{
    SubagentSnapshot, SubagentStatus, SubagentTranscriptEntryKind, TuiEngineEvent,
};
use grein_core::storage::sqlite::SqliteStorage;
use grein_tui::engine_port::TuiEnginePort;
use serde_json::{json, Value};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio::time::timeout;

struct StubAcpDriver {
    running: AtomicBool,
    session_seq: AtomicU32,
    subscribers: Mutex<HashMap<String, mpsc::UnboundedSender<DriverEvent>>>,
}

impl StubAcpDriver {
    fn new() -> Self {
        Self {
            running: AtomicBool::new(true),
            session_seq: AtomicU32::new(1),
            subscribers: Mutex::new(HashMap::new()),
        }
    }

    fn emit(&self, session_id: &str, event: DriverEvent) {
        if let Some(tx) = self.subscribers.lock().unwrap().get(session_id) {
            let _ = tx.send(event);
        }
    }
}

#[async_trait]
impl AgentDriver for StubAcpDriver {
    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult {
            protocol_version: 1,
            agent_name: Some("stub-acp".into()),
            agent_version: Some("1.0".into()),
            supports_system_prompt_append: true,
            supports_image_prompts: false,
            load_session: false,
            session_capabilities: Default::default(),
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
        let seq = self.session_seq.fetch_add(1, Ordering::Relaxed);
        Ok(AcpSessionInfo {
            session_id: format!("stub-sess-{seq}"),
            current_model_id: Some("claude-sonnet".into()),
            current_mode_id: Some("default".into()),
            available_models: Vec::new(),
            available_modes: Vec::new(),
            config_options: Vec::new(),
            available_commands: Vec::new(),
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
        Ok(())
    }

    async fn cancel_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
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
        match prompt {
            "NON_AGY_CLAUDE_SUBAGENT" => {
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-claude-1".into(),
                        name: "Agent".into(),
                        title: "Agent".into(),
                        args: Value::Null,
                        status: "pending".into(),
                        kind: Some("think".into()),
                        claude_tool_name: Some("Agent".into()),
                        raw_input: Some(json!({
                            "description": "Audit non-agy fallback",
                            "subagent_type": "Explore"
                        })),
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCallUpdate {
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-claude-1".into(),
                        name: "Agent".into(),
                        title: None,
                        status: "completed".into(),
                        output: "finished".into(),
                        kind: None,
                        claude_tool_name: Some("Agent".into()),
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::PromptCompleted {
                        session_id: session_id.to_string(),
                        stop_reason: "end_turn".into(),
                        usage: None,
                    },
                );
            }
            "INVOKE_SUBAGENT_STALE" => {
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.to_string(),
                        tool_call_id: "sa-stale-rpc".into(),
                        name: "invoke_subagent".into(),
                        title: "StaleInspector".into(),
                        args: json!({"Role": "StaleInspector", "TypeName": "research"}),
                        status: "pending".into(),
                        kind: None,
                        claude_tool_name: None,
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                self.emit(
                    session_id,
                    DriverEvent::ToolCallUpdate {
                        session_id: session_id.to_string(),
                        tool_call_id: "sa-stale-rpc".into(),
                        name: "invoke_subagent".into(),
                        title: None,
                        status: "completed".into(),
                        output:
                            "Created the following subagent:\n{\"conversationId\":\"c-stale-rpc\"}"
                                .into(),
                        kind: None,
                        claude_tool_name: None,
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
                tokio::time::sleep(Duration::from_millis(55)).await;
                self.emit(
                    session_id,
                    DriverEvent::PromptCompleted {
                        session_id: session_id.to_string(),
                        stop_reason: "end_turn".into(),
                        usage: None,
                    },
                );
            }
            "INVOKE_SUBAGENT_CANCEL" => {
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.to_string(),
                        tool_call_id: "sa-cancel-rpc".into(),
                        name: "Agent".into(),
                        title: "Agent".into(),
                        args: Value::Null,
                        status: "pending".into(),
                        kind: Some("think".into()),
                        claude_tool_name: Some("Agent".into()),
                        raw_input: Some(json!({
                            "description": "CancellableWorker",
                            "subagent_type": "research"
                        })),
                        parent_tool_use_id: None,
                    },
                );
            }
            _ => {
                self.emit(
                    session_id,
                    DriverEvent::PromptCompleted {
                        session_id: session_id.to_string(),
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

struct StubDriverFactory(Arc<StubAcpDriver>);

#[async_trait]
impl AgentDriverFactory for StubDriverFactory {
    async fn spawn(
        &self,
        _config: &AcpSpawnConfig,
    ) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.0) as Arc<dyn AgentDriver>)
    }
}

async fn wait_for_socket(sock_path: &Path) {
    for _ in 0..50 {
        if sock_path.exists() && UnixStream::connect(sock_path).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("daemon socket {} never became ready", sock_path.display());
}

#[tokio::test]
async fn guard5_large_transcript_bounded_tail_and_non_agy_fallback_over_rpc() {
    let temp = tempfile::tempdir().expect("tempdir");
    let brain = temp.path().join("brain");
    let child_log = brain.join("child-big-rpc/.system_generated/logs/transcript.jsonl");
    std::fs::create_dir_all(child_log.parent().unwrap()).expect("mkdir");

    let mut raw_jsonl = String::new();
    raw_jsonl.push_str(
        &json!({
            "step_index": 0,
            "response": "EARLY_DROP_MARKER_BEYOND_256K",
            "timestamp_ms": 100
        })
        .to_string(),
    );
    raw_jsonl.push('\n');

    let big_pad = "x".repeat(4_000);
    for i in 1..=90_u64 {
        raw_jsonl.push_str(
            &json!({
                "step_index": i,
                "thinking": big_pad,
                "timestamp_ms": 1_000 + i
            })
            .to_string(),
        );
        raw_jsonl.push('\n');
    }

    let many_lines = (1..=32)
        .map(|i| format!("line-{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let long_chars = "q".repeat(1_500);
    for i in 0..220_u64 {
        if i == 218 {
            raw_jsonl.push_str(
                &json!({
                    "step_index": 200 + i,
                    "tool_name": "run_command",
                    "output": many_lines,
                    "timestamp_ms": 5_000 + i
                })
                .to_string(),
            );
        } else if i == 219 {
            raw_jsonl.push_str(
                &json!({
                    "step_index": 200 + i,
                    "type": "FINAL_RESPONSE",
                    "response": format!("TAIL_KEEP_MARKER {long_chars}"),
                    "timestamp_ms": 5_000 + i
                })
                .to_string(),
            );
        } else {
            raw_jsonl.push_str(
                &json!({
                    "step_index": 200 + i,
                    "tool_calls": [{"name": "read_file", "args": {"Path": format!("src/mod_{i}.rs")}}],
                    "timestamp_ms": 5_000 + i
                })
                .to_string(),
            );
        }
        raw_jsonl.push('\n');
    }
    assert!(raw_jsonl.len() > 260 * 1024);
    std::fs::write(&child_log, raw_jsonl).expect("write transcript.jsonl");

    let observer = AntigravityBrainObserver::unattached(brain);
    let driver = Arc::new(StubAcpDriver::new());
    let storage = Arc::new(SqliteStorage::in_memory().expect("sqlite"));
    let acp_cfg = AcpBackendConfig {
        command: "stub-acp".into(),
        args: Vec::new(),
        auth_method: None,
        cwd: temp.path().to_path_buf(),
    };
    let mut deps = engine_deps_for_storage(storage, temp.path().to_path_buf(), Some(acp_cfg));
    deps.agent_factory = Arc::new(StubDriverFactory(Arc::clone(&driver)));
    deps.subagent_observer = Arc::clone(&observer) as Arc<dyn SubagentObserverPort>;

    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));
    let main = engine.ensure_main_thread().await.expect("main");

    // 1. Create a non-agy Claude Agent subagent through a real ACP turn
    engine
        .send_turn_for_thread(&main.thread_id, "NON_AGY_CLAUDE_SUBAGENT")
        .await
        .expect("non-agy turn");
    tokio::time::sleep(Duration::from_millis(60)).await;

    // 2. Register rich agy subagent linked to >256 KiB / >200-entry child transcript
    observer.register_subagent(
        &main.thread_id,
        SubagentSnapshot {
            id: "sa-agy-big".to_string(),
            role: "Deep Auditor".to_string(),
            agent_type: "research".to_string(),
            model: Some("gemini-2.5-pro".to_string()),
            activity: Some("reading logs".to_string()),
            status: SubagentStatus::Completed,
            started_at_ms: 4_000,
            completed_at_ms: None,
        },
    );
    observer.ingest_tool_output(
        &main.thread_id,
        "sa-agy-big",
        "Created the following subagent:\n{\"conversationId\":\"child-big-rpc\"}",
    );

    let sock_path = temp.path().join("guard5.sock");
    let sock_clone = sock_path.clone();
    let engine_clone = Arc::clone(&engine);
    let server = tokio::spawn(async move {
        let _ = run_daemon_with_engine(sock_clone, engine_clone).await;
    });
    wait_for_socket(&sock_path).await;

    let sock_client = Arc::new(
        UnixSocketEngineClient::connect(&sock_path)
            .await
            .expect("connect UnixSocketEngineClient"),
    );
    let tui_port =
        EngineClientPort::new_with_mode(Arc::clone(&sock_client), InitialSessionMode::Agent);

    let rich = tui_port
        .subagent_transcript(&main.thread_id, "sa-agy-big")
        .await
        .expect("subagent_transcript via TuiEnginePort")
        .expect("rich snapshot");
    assert!(rich.has_rich_log);
    assert!(rich.truncated);
    assert!(rich.entries.len() <= 200);
    assert_eq!(rich.entries.len(), 200);
    assert!(!rich.entries.iter().any(|e| {
        e.detail
            .as_deref()
            .is_some_and(|d| d.contains("EARLY_DROP_MARKER_BEYOND_256K"))
    }));

    let multiline_tool = &rich.entries[rich.entries.len() - 2];
    assert_eq!(multiline_tool.kind, SubagentTranscriptEntryKind::ToolCall);
    let multiline_detail = multiline_tool.detail.as_deref().expect("tool detail");
    assert!(multiline_detail.lines().count() <= 17);
    assert!(!multiline_detail.contains("line-17"));

    let tail_entry = rich.entries.last().expect("tail entry");
    assert_eq!(tail_entry.kind, SubagentTranscriptEntryKind::Message);
    let tail_detail = tail_entry.detail.as_deref().expect("tail detail");
    assert!(tail_detail.contains("TAIL_KEEP_MARKER"));
    assert!(tail_detail.chars().count() <= 1_200);

    // Non-agy Claude subagent captures rich Layer-1 entries (prompt + completion result)
    let claude_fallback = tui_port
        .subagent_transcript(&main.thread_id, "tc-claude-1")
        .await
        .expect("non-agy subagent_transcript")
        .expect("layer1 rich snapshot");
    assert!(claude_fallback.has_rich_log);
    assert!(!claude_fallback.truncated);
    assert!(claude_fallback.entries.iter().any(|e| {
        e.title == "Prompt"
            && e.detail
                .as_deref()
                .is_some_and(|d| d.contains("Audit non-agy fallback"))
    }));
    assert!(claude_fallback.entries.iter().any(|e| {
        e.kind == SubagentTranscriptEntryKind::Message
            && e.title == "Result"
            && e.detail.as_deref() == Some("finished")
    }));

    // Raw DaemonClient JSON-RPC check
    let mut raw = connect_to_daemon(&sock_path).await.expect("DaemonClient");
    let raw_tx = raw
        .session_subagent_transcript(&main.thread_id, "sa-agy-big")
        .await
        .expect("raw session.subagent_transcript");
    assert_eq!(raw_tx["result"]["has_rich_log"], true);
    assert_eq!(raw_tx["result"]["truncated"], true);

    server.abort();
    engine.shutdown().await;
}

#[tokio::test]
async fn retention_50_list_hydration_guard3_reset_and_guard4_reconciliation() {
    let temp = tempfile::tempdir().expect("tempdir");
    let brain = temp.path().join("brain");
    let stale_log = brain.join("c-stale-rpc/.system_generated/logs/transcript.jsonl");
    std::fs::create_dir_all(stale_log.parent().unwrap()).expect("mkdir");
    std::fs::write(
        &stale_log,
        format!("{}\n", json!({"step_index": 1, "thinking": "waiting"})),
    )
    .expect("write stale log");

    let observer = AntigravityBrainObserver::with_timings_unattached(
        brain,
        Duration::from_secs(60),
        Duration::from_millis(50),
    );
    let driver = Arc::new(StubAcpDriver::new());
    let storage = Arc::new(SqliteStorage::in_memory().expect("sqlite"));
    let acp_cfg = AcpBackendConfig {
        command: "stub-acp".into(),
        args: Vec::new(),
        auth_method: None,
        cwd: temp.path().to_path_buf(),
    };
    let mut deps = engine_deps_for_storage(storage, temp.path().to_path_buf(), Some(acp_cfg));
    deps.agent_factory = Arc::new(StubDriverFactory(Arc::clone(&driver)));
    deps.subagent_observer = Arc::clone(&observer) as Arc<dyn SubagentObserverPort>;

    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));
    let t1 = engine.ensure_main_thread().await.expect("t1");
    let t2 = engine
        .create_root_thread(Some("Sibling"))
        .await
        .expect("t2");

    // 1. Register 60 subagents on t1 (58 completed + 2 running) and 1 on t2 -> capped at 50 for t1.
    for i in 1..=58_u64 {
        observer.register_subagent(
            &t1.thread_id,
            SubagentSnapshot {
                id: format!("sa-done-{i:02}"),
                role: format!("Worker {i}"),
                agent_type: "research".to_string(),
                model: None,
                activity: Some("done".to_string()),
                status: SubagentStatus::Completed,
                started_at_ms: i * 10,
                completed_at_ms: None,
            },
        );
    }
    for i in 1..=2_u64 {
        observer.register_subagent(
            &t1.thread_id,
            SubagentSnapshot {
                id: format!("sa-live-{i}"),
                role: format!("Live {i}"),
                agent_type: "research".to_string(),
                model: None,
                activity: Some("running".to_string()),
                status: SubagentStatus::Running,
                started_at_ms: 10 + i,
                completed_at_ms: None,
            },
        );
    }
    observer.register_subagent(
        &t2.thread_id,
        SubagentSnapshot {
            id: "sa-t2".to_string(),
            role: "Sibling Worker".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: Some("running".to_string()),
            status: SubagentStatus::Running,
            started_at_ms: 500,
            completed_at_ms: None,
        },
    );

    let sock_path = temp.path().join("hydration.sock");
    let sock_clone = sock_path.clone();
    let engine_clone = Arc::clone(&engine);
    let server = tokio::spawn(async move {
        let _ = run_daemon_with_engine(sock_clone, engine_clone).await;
    });
    wait_for_socket(&sock_path).await;

    // Attach / reconnect client roundtrip via UnixSocketEngineClient + TuiEnginePort + DaemonClient
    let sock_client = Arc::new(
        UnixSocketEngineClient::connect(&sock_path)
            .await
            .expect("connect sock"),
    );
    let tui_port =
        EngineClientPort::new_with_mode(Arc::clone(&sock_client), InitialSessionMode::Agent);
    let mut sub_rx = tui_port.subscribe_events().await.expect("subscribe");

    let hydrated = tui_port.list_subagents().await.expect("list_subagents");
    let t1_subs = hydrated.get(&t1.thread_id).expect("t1 retained");
    assert_eq!(t1_subs.len(), 50);
    assert!(t1_subs
        .iter()
        .any(|s| s.id == "sa-live-1" && s.status == SubagentStatus::Running));
    assert!(t1_subs
        .iter()
        .any(|s| s.id == "sa-live-2" && s.status == SubagentStatus::Running));
    assert_eq!(hydrated.get(&t2.thread_id).map(Vec::len), Some(1));

    let mut raw = connect_to_daemon(&sock_path).await.expect("raw client");
    let raw_list = raw
        .session_list_subagents()
        .await
        .expect("raw list_subagents");
    assert_eq!(
        raw_list["result"][&t1.thread_id].as_array().map(Vec::len),
        Some(50)
    );

    // 2. Guard 3: reset_thread_session clears t1 and emits SubagentRemoved while preserving t2
    engine
        .reset_thread_session(&t1.thread_id)
        .await
        .expect("reset_thread_session");
    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    let mut removed_for_t1 = Vec::new();
    while tokio::time::Instant::now() < deadline {
        match timeout(Duration::from_millis(40), sub_rx.recv()).await {
            Ok(Some(TuiEngineEvent::SubagentRemoved {
                thread_id,
                subagent_id,
            })) => {
                assert_eq!(thread_id, t1.thread_id);
                removed_for_t1.push(subagent_id);
                if removed_for_t1.len() >= 50 {
                    break;
                }
            }
            Ok(Some(_)) => {}
            _ => break,
        }
    }
    assert!(!removed_for_t1.is_empty());
    let after_reset = tui_port.list_subagents().await.expect("list after reset");
    assert!(!after_reset.contains_key(&t1.thread_id));
    assert_eq!(after_reset.get(&t2.thread_id).map(Vec::len), Some(1));

    // 3. Guard 4 (Parent Idle): invoke_subagent launched in turn goes stale -> Failed ("stale · parent idle")
    engine.set_subagent_stale_quiet_threshold(Duration::from_millis(25));
    engine
        .send_turn_for_thread(&t1.thread_id, "INVOKE_SUBAGENT_STALE")
        .await
        .expect("stale turn");

    let mut saw_stale_idle = false;
    let idle_deadline = tokio::time::Instant::now() + Duration::from_millis(800);
    while tokio::time::Instant::now() < idle_deadline {
        match timeout(Duration::from_millis(50), sub_rx.recv()).await {
            Ok(Some(TuiEngineEvent::SubagentUpdated {
                thread_id,
                subagent,
            })) if thread_id == t1.thread_id
                && subagent.id == "sa-stale-rpc"
                && subagent.status == SubagentStatus::Failed
                && subagent.activity.as_deref() == Some("stale · parent idle") =>
            {
                saw_stale_idle = true;
                break;
            }
            Ok(Some(_)) => {}
            _ => {}
        }
    }
    assert!(saw_stale_idle, "expected stale parent idle SubagentUpdated");
    let after_stale = tui_port.list_subagents().await.expect("after stale list");
    assert!(
        after_stale.get(&t1.thread_id).is_some_and(|v| v
            .iter()
            .any(|s| s.id == "sa-stale-rpc" && s.status == SubagentStatus::Failed)),
        "sa-stale-rpc should be Failed before next solicited turn prunes it"
    );

    // 4. Guard 4 (Cancel Turn): starting a new turn prunes prior terminal subagents, and active Running subagent is reconciled to Failed ("cancelled")
    engine.set_subagent_stale_quiet_threshold(Duration::from_secs(60));
    let cancel_engine = Arc::clone(&engine);
    let cancel_tid = t1.thread_id.clone();
    let in_flight_turn = tokio::spawn(async move {
        let _ = cancel_engine
            .send_turn_for_thread(&cancel_tid, "INVOKE_SUBAGENT_CANCEL")
            .await;
    });
    let running_deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    let mut saw_running = false;
    while tokio::time::Instant::now() < running_deadline {
        match timeout(Duration::from_millis(40), sub_rx.recv()).await {
            Ok(Some(TuiEngineEvent::SubagentUpdated {
                thread_id,
                subagent,
            })) if thread_id == t1.thread_id
                && subagent.id == "sa-cancel-rpc"
                && subagent.status == SubagentStatus::Running =>
            {
                saw_running = true;
                break;
            }
            Ok(Some(_)) => {}
            _ => {}
        }
    }
    assert!(saw_running, "expected sa-cancel-rpc to start running");
    assert!(
        !tui_port
            .dismiss_subagent(&t1.thread_id, "sa-cancel-rpc")
            .await
            .expect("dismiss running over RPC"),
        "running subagent must not be dismissible"
    );

    engine
        .cancel_turn(&t1.thread_id)
        .await
        .expect("cancel_turn");
    let _ = timeout(Duration::from_millis(500), in_flight_turn).await;
    let cancel_deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    let mut saw_cancelled = false;
    while tokio::time::Instant::now() < cancel_deadline {
        match timeout(Duration::from_millis(40), sub_rx.recv()).await {
            Ok(Some(TuiEngineEvent::SubagentUpdated {
                thread_id,
                subagent,
            })) if thread_id == t1.thread_id
                && subagent.id == "sa-cancel-rpc"
                && subagent.status == SubagentStatus::Failed
                && subagent.activity.as_deref() == Some("cancelled") =>
            {
                saw_cancelled = true;
                break;
            }
            Ok(Some(_)) => {}
            _ => {}
        }
    }
    assert!(saw_cancelled, "expected cancelled SubagentUpdated");

    let final_list = tui_port.list_subagents().await.expect("final list");
    let t1_final = final_list
        .get(&t1.thread_id)
        .expect("t1 retained after reconcile");
    assert!(!t1_final.iter().any(|s| s.id == "sa-stale-rpc"));
    assert!(t1_final
        .iter()
        .any(|s| s.id == "sa-cancel-rpc" && s.status == SubagentStatus::Failed));

    // 5. RPC dismiss_subagent & dismiss_terminal_subagents roundtrip
    assert!(tui_port
        .dismiss_subagent(&t1.thread_id, "sa-cancel-rpc")
        .await
        .expect("dismiss cancelled over RPC"));
    let post_dismiss = tui_port.list_subagents().await.expect("post dismiss list");
    assert!(!post_dismiss.contains_key(&t1.thread_id));

    observer.register_subagent(
        &t1.thread_id,
        SubagentSnapshot {
            id: "sa-term-batch-1".to_string(),
            role: "Batch 1".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: Some("done".to_string()),
            status: SubagentStatus::Completed,
            started_at_ms: 900,
            completed_at_ms: Some(950),
        },
    );
    observer.register_subagent(
        &t1.thread_id,
        SubagentSnapshot {
            id: "sa-term-batch-2".to_string(),
            role: "Batch 2".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: Some("failed".to_string()),
            status: SubagentStatus::Failed,
            started_at_ms: 910,
            completed_at_ms: Some(960),
        },
    );
    observer.register_subagent(
        &t1.thread_id,
        SubagentSnapshot {
            id: "sa-live-batch-1".to_string(),
            role: "Live Batch".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: Some("running".to_string()),
            status: SubagentStatus::Running,
            started_at_ms: 920,
            completed_at_ms: None,
        },
    );
    assert_eq!(
        tui_port
            .dismiss_terminal_subagents(&t1.thread_id)
            .await
            .expect("dismiss terminal over RPC"),
        2
    );
    let after_batch = tui_port.list_subagents().await.expect("after batch");
    let remaining: Vec<&str> = after_batch
        .get(&t1.thread_id)
        .map(|v| v.iter().map(|s| s.id.as_str()).collect())
        .unwrap_or_default();
    assert_eq!(remaining, vec!["sa-live-batch-1"]);

    server.abort();
    engine.shutdown().await;
}
