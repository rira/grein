use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpPermissionOption, AcpSessionCapabilities, AcpSessionInfo,
    AcpSpawnConfig, AcpUsage, AgentDriver, AgentDriverError, AgentDriverFactory, DriverEvent,
    StdioAgentDriverFactory,
};
use grein_core::model::{NodeId, ThreadId, ThreadStatus};
use grein_core::port::dto::TuiEngineEvent;
use grein_core::storage::sqlite::SqliteStorage;
use serde_json::json;
use tokio::sync::{mpsc, oneshot, Notify};
use tokio::time::timeout;

use super::super::ports::{AgentTurnPort, ThreadUseCasePort};
use super::super::types::{parse_typed_id, PermissionDecisionPayload, RegisteredAgentProvider};
use super::listener::spawn_session_listener;
use super::{EngineDependencies, InProcessEngine, SessionListenerCmd};
use crate::subagent_watch::NoopSubagentObserver;

async fn dummy_driver() -> Arc<dyn AgentDriver> {
    let factory = StdioAgentDriverFactory::new();
    let cfg = AcpSpawnConfig::new("sh", ["-c", "cat"]);
    factory.spawn(&cfg).await.expect("spawn cat")
}

struct PhaseCancelStubDriver {
    running: AtomicBool,
    subscribers: Mutex<HashMap<String, mpsc::UnboundedSender<DriverEvent>>>,
    init_block: Option<Arc<Notify>>,
    init_entered: Option<Arc<Notify>>,
    new_session_block: Option<Arc<Notify>>,
    new_session_entered: Option<Arc<Notify>>,
    prompt_started: Option<Arc<Notify>>,
    prompt_count: AtomicUsize,
    emit_perm_and_stream: bool,
    perm_responded: Arc<Notify>,
}

impl PhaseCancelStubDriver {
    fn new() -> Self {
        Self {
            running: AtomicBool::new(true),
            subscribers: Mutex::new(HashMap::new()),
            init_block: None,
            init_entered: None,
            new_session_block: None,
            new_session_entered: None,
            prompt_started: None,
            prompt_count: AtomicUsize::new(0),
            emit_perm_and_stream: false,
            perm_responded: Arc::new(Notify::new()),
        }
    }

    fn emit(&self, session_id: &str, ev: DriverEvent) {
        if let Some(tx) = self.subscribers.lock().unwrap().get(session_id) {
            let _ = tx.send(ev);
        }
    }
}

#[async_trait]
impl AgentDriver for PhaseCancelStubDriver {
    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        if let Some(ref entered) = self.init_entered {
            entered.notify_waiters();
        }
        if let Some(ref block) = self.init_block {
            block.notified().await;
        }
        Ok(AcpInitializeResult {
            protocol_version: 1,
            agent_name: Some("stub".into()),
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
        if let Some(ref entered) = self.new_session_entered {
            entered.notify_waiters();
        }
        if let Some(ref block) = self.new_session_block {
            block.notified().await;
        }
        Ok(AcpSessionInfo {
            session_id: "stub-sess-1".into(),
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
        _request_id: serde_json::Value,
        _option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        self.perm_responded.notify_waiters();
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
        self.prompt_count.fetch_add(1, Ordering::SeqCst);
        if let Some(ref n) = self.prompt_started {
            n.notify_waiters();
        }
        if self.emit_perm_and_stream {
            self.emit(
                session_id,
                DriverEvent::PermissionRequested {
                    session_id: session_id.to_string(),
                    request_id: json!("perm-stub-1"),
                    tool_call_id: "tc-stub-1".into(),
                    tool_name: "run_command".into(),
                    title: "Run check".into(),
                    args: json!({"command": "echo hi"}),
                    kind: None,
                    claude_tool_name: None,
                    options: vec![
                        AcpPermissionOption {
                            option_id: "allow_once".into(),
                            name: "Allow".into(),
                            kind: "allow_once".into(),
                        },
                        AcpPermissionOption {
                            option_id: "reject_once".into(),
                            name: "Reject".into(),
                            kind: "reject_once".into(),
                        },
                    ],
                },
            );
            self.perm_responded.notified().await;
            tokio::time::sleep(Duration::from_millis(15)).await;
            self.emit(
                session_id,
                DriverEvent::StreamChunk {
                    session_id: session_id.to_string(),
                    text: format!("reply:{prompt}"),
                    parent_tool_use_id: None,
                },
            );
        } else {
            self.emit(
                session_id,
                DriverEvent::StreamChunk {
                    session_id: session_id.to_string(),
                    text: format!("reply:{prompt}"),
                    parent_tool_use_id: None,
                },
            );
        }
        self.emit(
            session_id,
            DriverEvent::PromptCompleted {
                session_id: session_id.to_string(),
                stop_reason: "end_turn".into(),
                usage: None,
            },
        );
        Ok(())
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        self.running.store(false, Ordering::SeqCst);
        Ok(())
    }
}

struct StubFactory {
    driver: Arc<PhaseCancelStubDriver>,
}

#[async_trait]
impl AgentDriverFactory for StubFactory {
    async fn spawn(&self, _cfg: &AcpSpawnConfig) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.driver) as Arc<dyn AgentDriver>)
    }
}

fn build_engine_with_driver(
    temp_dir: &Path,
    driver: Arc<PhaseCancelStubDriver>,
) -> Arc<InProcessEngine> {
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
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
        driver_factory: Arc::new(StubFactory { driver }),
        subagent_observer: Arc::new(NoopSubagentObserver::new()),
        quota_provider: None,
    };
    let mut deps = EngineDependencies::for_storage(storage, temp_dir.to_path_buf(), None);
    deps.providers = vec![provider];
    Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"))
}

#[tokio::test]
async fn prompt_completed_cancel_stop_reasons_emit_turn_cancelled_and_idle() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;
    let mut rx = engine.subscribe_tui_events();

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-cancel-reasons".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    for reason in [
        "cancelled",
        "CANCELED",
        " interrupted ",
        "user_cancelled",
        "abort",
        "AbOrTeD",
    ] {
        let (done_tx, done_rx) = oneshot::channel();
        let (ack_tx, ack_rx) = oneshot::channel();
        cmd_tx
            .send(SessionListenerCmd::StartSolicited {
                user_node_id: leaf,
                done_tx,
                ack_tx,
            })
            .unwrap();
        ack_rx.await.unwrap();

        ev_tx
            .send(DriverEvent::PromptCompleted {
                session_id: "s-cancel-reasons".into(),
                stop_reason: reason.to_string(),
                usage: Some(AcpUsage {
                    input_tokens: 10,
                    output_tokens: 5,
                    total_tokens: 15,
                    ..Default::default()
                }),
            })
            .unwrap();
        done_rx.await.unwrap().expect("turn resolves");

        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }
        assert!(
            events.iter().any(|e| matches!(
                e,
                TuiEngineEvent::TurnCancelled {
                    thread_id,
                    stop_reason: Some(sr),
                    billed_tokens: Some(15),
                } if thread_id == &main.thread_id && sr == reason
            )),
            "expected TurnCancelled for stop_reason {reason:?}, got {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, TuiEngineEvent::TurnCompleted { .. })),
            "must not emit TurnCompleted for stop_reason {reason:?}: {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                TuiEngineEvent::ThreadStatusChanged { thread_id, status }
                    if thread_id == &main.thread_id && status == "idle"
            )),
            "expected idle status after TurnCancelled: {events:?}"
        );
        assert_eq!(
            engine
                .runtime
                .storage
                .get_thread(&tid)
                .unwrap()
                .unwrap()
                .status,
            ThreadStatus::Idle
        );
    }

    // Normal completion still emits TurnCompleted.
    let (done_tx, done_rx) = oneshot::channel();
    let (ack_tx, ack_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::StartSolicited {
            user_node_id: leaf,
            done_tx,
            ack_tx,
        })
        .unwrap();
    ack_rx.await.unwrap();
    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "s-cancel-reasons".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        })
        .unwrap();
    done_rx.await.unwrap().expect("end_turn resolves");

    let mut normal_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        normal_events.push(ev);
    }
    assert!(normal_events
        .iter()
        .any(|e| matches!(e, TuiEngineEvent::TurnCompleted { .. })));

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn tool_call_update_cancelled_and_aborted_statuses_are_terminal() {
    let temp = tempfile::tempdir().expect("tempdir");
    let engine = InProcessEngine::open_with_config(
        &temp.path().join("s.db"),
        temp.path().to_path_buf(),
        None,
    )
    .expect("open");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;
    let mut rx = engine.subscribe_tui_events();

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-tool-cancel".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    for (idx, status) in ["cancelled", "canceled", "aborted"].iter().enumerate() {
        let tc_id = format!("tc-{idx}");
        ev_tx
            .send(DriverEvent::ToolCall {
                session_id: "s-tool-cancel".into(),
                tool_call_id: tc_id.clone(),
                name: "run_command".into(),
                title: "Run".into(),
                args: json!({}),
                status: "pending".into(),
                kind: None,
                claude_tool_name: None,
                raw_input: None,
                parent_tool_use_id: None,
            })
            .unwrap();
        ev_tx
            .send(DriverEvent::ToolCallUpdate {
                session_id: "s-tool-cancel".into(),
                tool_call_id: tc_id.clone(),
                name: "run_command".into(),
                title: None,
                status: (*status).to_string(),
                output: String::new(),
                kind: None,
                claude_tool_name: None,
                raw_input: None,
                parent_tool_use_id: None,
            })
            .unwrap();
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut events = Vec::new();
    loop {
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }
        let all_done = (0..3).all(|idx| {
            let tc_id = format!("tc-{idx}");
            events.iter().any(|e| {
                matches!(
                    e,
                    TuiEngineEvent::ToolResult {
                        tool_call_id: Some(id),
                        is_error: true,
                        ..
                    } if id == &tc_id
                )
            })
        });
        if all_done || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    for idx in 0..3 {
        let tc_id = format!("tc-{idx}");
        assert!(
            events.iter().any(|e| matches!(
                e,
                TuiEngineEvent::ToolResult {
                    tool_call_id: Some(id),
                    is_error: true,
                    ..
                } if id == &tc_id
            )),
            "expected terminal ToolResult(is_error=true) for {tc_id}: {events:?}"
        );
    }
    assert!(
        events.iter().any(|e| matches!(
            e,
            TuiEngineEvent::ToolActivityUpdated {
                tool_name: None,
                ..
            }
        )),
        "expected ToolActivityUpdated(None) after terminal tool updates: {events:?}"
    );

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn send_turn_emits_connecting_waiting_streaming_and_resolve_permission_restores_waiting() {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver = Arc::new(PhaseCancelStubDriver::new());
    let mut driver_mut = PhaseCancelStubDriver::new();
    driver_mut.emit_perm_and_stream = true;
    drop(driver);
    let driver = Arc::new(driver_mut);

    let engine = build_engine_with_driver(temp.path(), Arc::clone(&driver));
    let main = engine.ensure_main_thread().await.expect("main");
    let mut rx = engine.subscribe_tui_events();

    let eng_perm = Arc::clone(&engine);
    let main_id = main.thread_id.clone();
    let perm_task = tokio::spawn(async move {
        let mut statuses = Vec::new();
        while let Ok(Some(ev)) = timeout(Duration::from_secs(5), rx.recv()).await {
            match &ev {
                TuiEngineEvent::ThreadStatusChanged { thread_id, status }
                    if thread_id == &main_id =>
                {
                    statuses.push(status.clone());
                    if status == "idle" {
                        break;
                    }
                }
                TuiEngineEvent::PermissionRequested { request_id, .. } => {
                    eng_perm
                        .resolve_permission(PermissionDecisionPayload::simple(
                            request_id.clone(),
                            true,
                        ))
                        .await
                        .expect("resolve permission");
                }
                _ => {}
            }
        }
        statuses
    });

    engine
        .send_turn_for_thread(&main.thread_id, "hello phases")
        .await
        .expect("send_turn");

    let statuses = perm_task.await.expect("join");
    assert_eq!(
        statuses,
        vec![
            "connecting",
            "waiting",
            "permission_required",
            "waiting",
            "streaming",
            "idle",
        ],
        "expected granular phase transitions, got {statuses:?}"
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn resolve_permission_denied_does_not_emit_waiting() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut d = PhaseCancelStubDriver::new();
    d.emit_perm_and_stream = true;
    let driver = Arc::new(d);

    let engine = build_engine_with_driver(temp.path(), Arc::clone(&driver));
    let main = engine.ensure_main_thread().await.expect("main");
    let mut rx = engine.subscribe_tui_events();

    let eng_perm = Arc::clone(&engine);
    let main_id = main.thread_id.clone();
    let perm_task = tokio::spawn(async move {
        let mut statuses = Vec::new();
        while let Ok(Some(ev)) = timeout(Duration::from_secs(5), rx.recv()).await {
            match &ev {
                TuiEngineEvent::ThreadStatusChanged { thread_id, status }
                    if thread_id == &main_id =>
                {
                    statuses.push(status.clone());
                    if status == "idle" {
                        break;
                    }
                }
                TuiEngineEvent::PermissionRequested { request_id, .. } => {
                    eng_perm
                        .resolve_permission(PermissionDecisionPayload::simple(
                            request_id.clone(),
                            false,
                        ))
                        .await
                        .expect("deny permission");
                }
                _ => {}
            }
        }
        statuses
    });

    engine
        .send_turn_for_thread(&main.thread_id, "deny test")
        .await
        .expect("send_turn");

    let statuses = perm_task.await.expect("join");
    assert_eq!(
        statuses,
        vec![
            "connecting",
            "waiting",
            "permission_required",
            "streaming",
            "idle",
        ],
        "denied permission must not emit waiting restore: {statuses:?}"
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn cancel_turn_during_startup_initialize_aborts_cleanly_and_pauses_queue() {
    let temp = tempfile::tempdir().expect("tempdir");
    let init_block = Arc::new(Notify::new());
    let init_entered = Arc::new(Notify::new());
    let mut d = PhaseCancelStubDriver::new();
    d.init_block = Some(Arc::clone(&init_block));
    d.init_entered = Some(Arc::clone(&init_entered));
    let driver = Arc::new(d);

    let engine = build_engine_with_driver(temp.path(), Arc::clone(&driver));
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let mut rx = engine.subscribe_tui_events();

    let first = engine
        .enqueue_thread_turn(&main.thread_id, "stuck in initialize", &[])
        .await
        .expect("enqueue 1");
    assert!(first.started);

    timeout(Duration::from_secs(2), init_entered.notified())
        .await
        .expect("initialize entered");

    let second = engine
        .enqueue_thread_turn(&main.thread_id, "queued follow up", &[])
        .await
        .expect("enqueue 2");
    assert!(!second.started);

    engine
        .cancel_turn(&main.thread_id)
        .await
        .expect("cancel_turn");

    let mut saw_cancelled = false;
    let mut saw_idle = false;
    let mut saw_paused = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !(saw_cancelled && saw_idle && saw_paused) {
        if let Ok(Some(ev)) = timeout(Duration::from_millis(100), rx.recv()).await {
            match ev {
                TuiEngineEvent::TurnCancelled {
                    thread_id,
                    stop_reason,
                    billed_tokens,
                } if thread_id == main.thread_id => {
                    assert_eq!(stop_reason.as_deref(), Some("cancelled"));
                    assert_eq!(billed_tokens, None);
                    saw_cancelled = true;
                }
                TuiEngineEvent::ThreadStatusChanged { thread_id, status }
                    if thread_id == main.thread_id && status == "idle" =>
                {
                    saw_idle = true;
                }
                TuiEngineEvent::TurnQueueUpdated {
                    thread_id,
                    queued,
                    paused,
                } if thread_id == main.thread_id && paused && queued.len() == 1 => {
                    saw_paused = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_cancelled, "expected TurnCancelled on startup cancel");
    assert!(saw_idle, "expected idle status on startup cancel");
    assert!(saw_paused, "expected queue paused on startup cancel");
    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&tid)
            .unwrap()
            .unwrap()
            .status,
        ThreadStatus::Idle
    );
    assert_eq!(
        driver.prompt_count.load(Ordering::SeqCst),
        0,
        "submit_prompt must not be called after startup cancel"
    );

    init_block.notify_waiters();
    engine.shutdown().await;
}

#[tokio::test]
async fn cancel_turn_during_new_session_aborts_cleanly_before_submit_prompt() {
    let temp = tempfile::tempdir().expect("tempdir");
    let ns_block = Arc::new(Notify::new());
    let ns_entered = Arc::new(Notify::new());
    let mut d = PhaseCancelStubDriver::new();
    d.new_session_block = Some(Arc::clone(&ns_block));
    d.new_session_entered = Some(Arc::clone(&ns_entered));
    let driver = Arc::new(d);

    let engine = build_engine_with_driver(temp.path(), Arc::clone(&driver));
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let mut rx = engine.subscribe_tui_events();

    let eng_for_turn = Arc::clone(&engine);
    let main_id = main.thread_id.clone();
    let turn_task = tokio::spawn(async move {
        eng_for_turn
            .send_turn_for_thread(&main_id, "stuck in new_session")
            .await
    });

    timeout(Duration::from_secs(2), ns_entered.notified())
        .await
        .expect("new_session entered");

    engine
        .cancel_turn(&main.thread_id)
        .await
        .expect("cancel_turn");

    let turn_res = timeout(Duration::from_secs(2), turn_task)
        .await
        .expect("turn task must finish immediately on startup cancel")
        .expect("join ok");
    assert!(turn_res.is_ok(), "startup cancel returns Ok: {turn_res:?}");

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(
        events.iter().any(|e| matches!(
            e,
            TuiEngineEvent::TurnCancelled {
                thread_id,
                stop_reason: Some(sr),
                billed_tokens: None,
            } if thread_id == &main.thread_id && sr == "cancelled"
        )),
        "expected TurnCancelled: {events:?}"
    );
    assert!(
        events.iter().any(|e| matches!(
            e,
            TuiEngineEvent::ThreadStatusChanged { thread_id, status }
                if thread_id == &main.thread_id && status == "idle"
        )),
        "expected idle status: {events:?}"
    );
    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&tid)
            .unwrap()
            .unwrap()
            .status,
        ThreadStatus::Idle
    );
    assert_eq!(driver.prompt_count.load(Ordering::SeqCst), 0);

    ns_block.notify_waiters();
    engine.shutdown().await;
}
