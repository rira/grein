use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpPermissionOption, AcpSessionCapabilities, AcpSessionInfo,
    AcpSpawnConfig, AgentDriver, AgentDriverError, AgentDriverFactory, DriverEvent,
};
use grein_core::model::{NodeId, ThreadId, ThreadStatus};
use grein_core::port::dto::{SubagentStatus, TuiEngineEvent};
use grein_core::storage::sqlite::SqliteStorage;
use serde_json::json;
use tokio::sync::{mpsc, oneshot, Notify};
use tokio::time::timeout;

use super::super::ports::{AgentTurnPort, ThreadUseCasePort};
use super::super::types::{parse_typed_id, PermissionDecisionPayload, RegisteredAgentProvider};
use super::listener::spawn_session_listener;
use super::{
    ActiveAcpSession, EngineDependencies, InProcessEngine, PendingPermissionRecord,
    SessionListenerCmd,
};
use crate::subagent_watch::NoopSubagentObserver;

struct PermListenerStubDriver {
    running: AtomicBool,
    subscribers: Mutex<HashMap<String, mpsc::UnboundedSender<DriverEvent>>>,
    emit_stream_before_perm_respond_returns: bool,
    wait_for_perm_response_in_submit: bool,
    perm_responses: Mutex<Vec<Option<String>>>,
    perm_responded: Arc<Notify>,
}

impl PermListenerStubDriver {
    fn new() -> Self {
        Self {
            running: AtomicBool::new(true),
            subscribers: Mutex::new(HashMap::new()),
            emit_stream_before_perm_respond_returns: false,
            wait_for_perm_response_in_submit: false,
            perm_responses: Mutex::new(Vec::new()),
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
impl AgentDriver for PermListenerStubDriver {
    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult {
            protocol_version: 1,
            agent_name: Some("perm-stub".into()),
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
            session_id: "perm-sess-1".into(),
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
        option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        self.perm_responses
            .lock()
            .unwrap()
            .push(option_id.map(str::to_string));
        if self.emit_stream_before_perm_respond_returns {
            self.emit(
                "perm-sess-1",
                DriverEvent::StreamChunk {
                    session_id: "perm-sess-1".into(),
                    text: "fast-chunk".into(),
                    parent_tool_use_id: None,
                },
            );
            tokio::task::yield_now().await;
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        self.perm_responded.notify_waiters();
        Ok(())
    }

    async fn cancel_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
        if self.wait_for_perm_response_in_submit {
            // Only complete if respond_permission was already called (proving cancel doesn't hang).
            if !self.perm_responses.lock().unwrap().is_empty() {
                self.emit(
                    session_id,
                    DriverEvent::PromptCompleted {
                        session_id: session_id.to_string(),
                        stop_reason: "cancelled".into(),
                        usage: None,
                    },
                );
            }
        }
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
        if self.emit_stream_before_perm_respond_returns {
            self.emit(
                session_id,
                DriverEvent::PermissionRequested {
                    session_id: session_id.to_string(),
                    request_id: json!("perm-race-1"),
                    tool_call_id: "tc-race-1".into(),
                    tool_name: "run_command".into(),
                    title: "Run".into(),
                    args: json!({"command": "echo 1"}),
                    kind: None,
                    claude_tool_name: None,
                    options: vec![AcpPermissionOption {
                        option_id: "allow_once".into(),
                        name: "Allow".into(),
                        kind: "allow_once".into(),
                    }],
                },
            );
            self.perm_responded.notified().await;
            tokio::time::sleep(Duration::from_millis(30)).await;
            self.emit(
                session_id,
                DriverEvent::PromptCompleted {
                    session_id: session_id.to_string(),
                    stop_reason: "end_turn".into(),
                    usage: None,
                },
            );
            return Ok(());
        }
        if self.wait_for_perm_response_in_submit {
            self.emit(
                session_id,
                DriverEvent::PermissionRequested {
                    session_id: session_id.to_string(),
                    request_id: json!("perm-hang-1"),
                    tool_call_id: "tc-hang-1".into(),
                    tool_name: "run_command".into(),
                    title: "Run".into(),
                    args: json!({"command": "echo hang"}),
                    kind: None,
                    claude_tool_name: None,
                    options: vec![AcpPermissionOption {
                        option_id: "allow_once".into(),
                        name: "Allow".into(),
                        kind: "allow_once".into(),
                    }],
                },
            );
            self.perm_responded.notified().await;
            return Ok(());
        }
        self.emit(
            session_id,
            DriverEvent::StreamChunk {
                session_id: session_id.to_string(),
                text: format!("ok:{prompt}"),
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
        Ok(())
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        self.running.store(false, Ordering::SeqCst);
        Ok(())
    }
}

struct PermStubFactory {
    driver: Arc<PermListenerStubDriver>,
}

#[async_trait]
impl AgentDriverFactory for PermStubFactory {
    async fn spawn(&self, _cfg: &AcpSpawnConfig) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.driver) as Arc<dyn AgentDriver>)
    }
}

fn build_perm_engine(temp_dir: &Path, driver: Arc<PermListenerStubDriver>) -> Arc<InProcessEngine> {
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
        driver_factory: Arc::new(PermStubFactory { driver }),
        subagent_observer: Arc::new(NoopSubagentObserver::new()),
        quota_provider: None,
    };
    let mut deps = EngineDependencies::for_storage(storage, temp_dir.to_path_buf(), None);
    deps.providers = vec![provider];
    Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"))
}

#[tokio::test]
async fn bug1_permission_restore_does_not_overwrite_streaming_or_idle_and_checks_other_pending() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut d = PermListenerStubDriver::new();
    d.emit_stream_before_perm_respond_returns = true;
    let driver = Arc::new(d);
    let engine = build_perm_engine(temp.path(), Arc::clone(&driver));
    let main = engine.ensure_main_thread().await.expect("main");
    let mut rx = engine.subscribe_tui_events();

    let eng_perm = Arc::clone(&engine);
    let main_id = main.thread_id.clone();
    let perm_task = tokio::spawn(async move {
        let mut statuses = Vec::new();
        while let Ok(Some(ev)) = timeout(Duration::from_secs(3), rx.recv()).await {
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
        .send_turn_for_thread(&main.thread_id, "perm race")
        .await
        .expect("send_turn");
    let statuses = perm_task.await.expect("join");
    let perm_idx = statuses
        .iter()
        .position(|s| s == "permission_required")
        .expect("permission_required");
    assert!(
        !statuses[perm_idx + 1..].iter().any(|s| s == "waiting"),
        "must not emit stale 'waiting' after StreamChunk already moved status to streaming: {statuses:?}"
    );
    engine.shutdown().await;

    // 1b: Two pending permissions in same active session -> resolving 1st keeps permission_required, resolving 2nd emits waiting.
    let driver2 = Arc::new(PermListenerStubDriver::new());
    let engine2 = build_perm_engine(temp.path(), Arc::clone(&driver2));
    let main2 = engine2.ensure_main_thread().await.expect("main2");
    let tid2: ThreadId = parse_typed_id(&main2.thread_id).expect("tid2");
    let leaf2: NodeId = parse_typed_id(&main2.active_leaf_id).expect("leaf2");
    let mut rx2 = engine2.subscribe_tui_events();

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine2.runtime),
        tid2,
        main2.thread_id.clone(),
        "s-multi-perm".into(),
        Arc::clone(&driver2) as Arc<dyn AgentDriver>,
        leaf2,
        ev_rx,
        cmd_rx,
    );
    {
        let mut state = engine2.runtime.lock().unwrap();
        state.active_acp_sessions.insert(
            main2.thread_id.clone(),
            ActiveAcpSession {
                provider_id: "stub".into(),
                driver_scope_key: "default".into(),
                session_id: "s-multi-perm".into(),
                driver_gen: 1,
                supports_image_prompts: false,
                model: None,
                mode: None,
                effort: None,
                config_options: Vec::new(),
                available_commands: Vec::new(),
                commands_settled: true,
                has_legacy_model: false,
                has_legacy_mode: false,
                pending_landmarks: Vec::new(),
                plan_entries: Vec::new(),
                context_usage: None,
                cmd_tx: cmd_tx.clone(),
                commands_notify: Arc::new(Notify::new()),
                listener_handle: None,
            },
        );
    }

    let (done_tx, _done_rx) = oneshot::channel();
    let (ack_tx, ack_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::StartSolicited {
            user_node_id: leaf2,
            done_tx,
            ack_tx,
        })
        .unwrap();
    ack_rx.await.unwrap();

    for req_num in [1, 2] {
        ev_tx
            .send(DriverEvent::PermissionRequested {
                session_id: "s-multi-perm".into(),
                request_id: json!(req_num),
                tool_call_id: format!("tc-{req_num}"),
                tool_name: "run_command".into(),
                title: "Run".into(),
                args: json!({}),
                kind: None,
                claude_tool_name: None,
                options: vec![AcpPermissionOption {
                    option_id: "allow".into(),
                    name: "Allow".into(),
                    kind: "allow_once".into(),
                }],
            })
            .unwrap();
    }

    let mut req_ids = Vec::new();
    timeout(Duration::from_secs(2), async {
        while req_ids.len() < 2 {
            if let Some(TuiEngineEvent::PermissionRequested { request_id, .. }) = rx2.recv().await {
                req_ids.push(request_id);
            }
        }
    })
    .await
    .expect("2 permission requests");

    engine2
        .resolve_permission(PermissionDecisionPayload::simple(req_ids[0].clone(), true))
        .await
        .expect("resolve 1");
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(
        engine2
            .runtime
            .storage
            .get_thread(&tid2)
            .unwrap()
            .unwrap()
            .status,
        ThreadStatus::PermissionRequired
    );

    engine2
        .resolve_permission(PermissionDecisionPayload::simple(req_ids[1].clone(), true))
        .await
        .expect("resolve 2");
    let mut saw_waiting = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(TuiEngineEvent::ThreadStatusChanged { thread_id, status })) =
            timeout(Duration::from_millis(40), rx2.recv()).await
        {
            if thread_id == main2.thread_id && status == "waiting" {
                saw_waiting = true;
                break;
            }
        }
    }
    assert!(
        saw_waiting,
        "resolving last pending permission must emit waiting"
    );
    assert_eq!(
        engine2
            .runtime
            .storage
            .get_thread(&tid2)
            .unwrap()
            .unwrap()
            .status,
        ThreadStatus::Streaming
    );

    engine2.runtime.lock().unwrap().active_acp_sessions.clear();
    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
    engine2.shutdown().await;
}

#[tokio::test]
async fn bug2_cancel_turn_during_permission_required_responds_none_and_prunes_pending() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut d = PermListenerStubDriver::new();
    d.wait_for_perm_response_in_submit = true;
    let driver = Arc::new(d);
    let engine = build_perm_engine(temp.path(), Arc::clone(&driver));
    let main = engine.ensure_main_thread().await.expect("main");
    let mut rx = engine.subscribe_tui_events();

    let eng_turn = Arc::clone(&engine);
    let main_id = main.thread_id.clone();
    let turn_task = tokio::spawn(async move {
        eng_turn
            .send_turn_for_thread(&main_id, "blocked on perm")
            .await
    });

    timeout(Duration::from_secs(2), async {
        loop {
            if matches!(
                rx.recv().await,
                Some(TuiEngineEvent::PermissionRequested { .. })
            ) {
                break;
            }
        }
    })
    .await
    .expect("PermissionRequested");

    timeout(Duration::from_secs(2), engine.cancel_turn(&main.thread_id))
        .await
        .expect("cancel_turn must not hang while in PermissionRequired")
        .expect("cancel_turn ok");

    let turn_res = timeout(Duration::from_secs(2), turn_task)
        .await
        .expect("turn must unwind after cancel_turn")
        .expect("join");
    assert!(turn_res.is_ok(), "turn unwind ok: {turn_res:?}");
    assert_eq!(
        *driver.perm_responses.lock().unwrap(),
        vec![None],
        "cancel_turn must call respond_permission(..., None)"
    );
    assert!(
        engine
            .runtime
            .lock()
            .unwrap()
            .pending_permissions
            .is_empty(),
        "pending_permissions must be drained/pruned on cancel"
    );

    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-prune".into(),
        Arc::clone(&driver) as Arc<dyn AgentDriver>,
        leaf,
        ev_rx,
        cmd_rx,
    );

    async fn wait_for_pending_len(engine: &InProcessEngine, expected: usize, msg: &str) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            if engine.runtime.lock().unwrap().pending_permissions.len() == expected {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "{msg} (expected {expected}, got {})",
                engine.runtime.lock().unwrap().pending_permissions.len()
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    ev_tx
        .send(DriverEvent::PermissionRequested {
            session_id: "s-prune".into(),
            request_id: json!(101),
            tool_call_id: "tc-101".into(),
            tool_name: "run_command".into(),
            title: "Run".into(),
            args: json!({}),
            kind: None,
            claude_tool_name: None,
            options: vec![AcpPermissionOption {
                option_id: "allow".into(),
                name: "Allow".into(),
                kind: "allow_once".into(),
            }],
        })
        .unwrap();
    wait_for_pending_len(&engine, 1, "PermissionRequested 101 must register").await;

    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "s-prune".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        })
        .unwrap();
    wait_for_pending_len(&engine, 0, "PromptCompleted must prune pending_permissions").await;

    ev_tx
        .send(DriverEvent::PermissionRequested {
            session_id: "s-prune".into(),
            request_id: json!(102),
            tool_call_id: "tc-102".into(),
            tool_name: "run_command".into(),
            title: "Run".into(),
            args: json!({}),
            kind: None,
            claude_tool_name: None,
            options: vec![AcpPermissionOption {
                option_id: "allow".into(),
                name: "Allow".into(),
                kind: "allow_once".into(),
            }],
        })
        .unwrap();
    wait_for_pending_len(&engine, 1, "PermissionRequested 102 must register").await;

    ev_tx
        .send(DriverEvent::Error {
            session_id: Some("s-prune".into()),
            message: "boom".into(),
        })
        .unwrap();
    wait_for_pending_len(
        &engine,
        0,
        "DriverEvent::Error must prune pending_permissions",
    )
    .await;

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
    engine.shutdown().await;
}

#[tokio::test]
async fn bug5_cancelled_prompt_completed_clears_tools_and_fails_current_turn_subagents() {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver = Arc::new(PermListenerStubDriver::new());
    let engine = build_perm_engine(temp.path(), Arc::clone(&driver));
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let mut rx = engine.subscribe_tui_events();

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-cancel-tools".into(),
        Arc::clone(&driver) as Arc<dyn AgentDriver>,
        leaf,
        ev_rx,
        cmd_rx,
    );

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
        .send(DriverEvent::ToolCall {
            session_id: "s-cancel-tools".into(),
            tool_call_id: "tc-read".into(),
            name: "read_file".into(),
            title: "Read".into(),
            args: json!({"path": "a.rs"}),
            status: "pending".into(),
            kind: None,
            claude_tool_name: None,
            raw_input: None,
            parent_tool_use_id: None,
        })
        .unwrap();
    ev_tx
        .send(DriverEvent::ToolCall {
            session_id: "s-cancel-tools".into(),
            tool_call_id: "sa-cur".into(),
            name: "Task".into(),
            title: "Worker".into(),
            args: json!({"name": "Worker", "subagent_type": "research"}),
            status: "pending".into(),
            kind: None,
            claude_tool_name: Some("Task".into()),
            raw_input: None,
            parent_tool_use_id: None,
        })
        .unwrap();
    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "s-cancel-tools".into(),
            stop_reason: "cancelled".into(),
            usage: None,
        })
        .unwrap();
    done_rx.await.unwrap().expect("resolves");

    ev_tx
        .send(DriverEvent::ToolCallUpdate {
            session_id: "s-cancel-tools".into(),
            tool_call_id: "tc-read".into(),
            name: "".into(),
            title: None,
            status: "completed".into(),
            output: "late".into(),
            kind: None,
            claude_tool_name: None,
            raw_input: None,
            parent_tool_use_id: None,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(
        events.iter().any(|e| matches!(
            e,
            TuiEngineEvent::ToolActivityUpdated { thread_id, tool_name: None }
                if thread_id == &main.thread_id
        )),
        "cancelled PromptCompleted must clear tool activity: {events:?}"
    );
    assert!(
        events.iter().any(|e| matches!(
            e,
            TuiEngineEvent::SubagentUpdated { thread_id, subagent }
                if thread_id == &main.thread_id
                    && subagent.id == "sa-cur"
                    && subagent.status == SubagentStatus::Failed
        )),
        "cancelled PromptCompleted must fail current-turn subagent: {events:?}"
    );
    assert!(
        !events.iter().any(|e| matches!(
            e,
            TuiEngineEvent::ToolResult { tool_call_id: Some(id), tool_name, .. }
                if id == "tc-read" && tool_name == "read_file"
        )),
        "active_tool_names must have been cleared on cancel: {events:?}"
    );

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
    engine.shutdown().await;
}

#[tokio::test]
async fn bug6_unsolicited_prompt_completed_trims_whitespace_and_skips_when_already_idle() {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver = Arc::new(PermListenerStubDriver::new());
    let engine = build_perm_engine(temp.path(), Arc::clone(&driver));
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let mut rx = engine.subscribe_tui_events();

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-bug6".into(),
        Arc::clone(&driver) as Arc<dyn AgentDriver>,
        leaf,
        ev_rx,
        cmd_rx,
    );

    ev_tx
        .send(DriverEvent::StreamChunk {
            session_id: "s-bug6".into(),
            text: "   \n\t ".into(),
            parent_tool_use_id: None,
        })
        .unwrap();
    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "s-bug6".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        engine
            .get_thread_transcript(&main.thread_id)
            .await
            .unwrap()
            .is_empty(),
        "whitespace-only unsolicited PromptCompleted must not persist assistant node"
    );
    while rx.try_recv().is_ok() {}

    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "s-bug6".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    let mut idle_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        idle_events.push(ev);
    }
    assert!(
        !idle_events.iter().any(|e| matches!(
            e,
            TuiEngineEvent::TurnCompleted { .. } | TuiEngineEvent::TurnCancelled { .. }
        )),
        "PromptCompleted while Idle must not emit duplicate TurnCompleted/TurnCancelled: {idle_events:?}"
    );

    ev_tx
        .send(DriverEvent::Error {
            session_id: Some("s-bug6".into()),
            message: "err-before-stray".into(),
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    while rx.try_recv().is_ok() {}
    {
        let mut state = engine.runtime.lock().unwrap();
        state.pending_permissions.insert(
            "s-bug6:999".into(),
            PendingPermissionRecord {
                driver: Arc::clone(&driver) as Arc<dyn AgentDriver>,
                json_rpc_id: json!(999),
                options: Vec::new(),
                session_id: "s-bug6".into(),
                thread_id: main.thread_id.clone(),
                request: grein_acp::ToolInvocationRequest::new("run", json!({})),
                policy_gate: None,
            },
        );
    }
    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "s-bug6".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&tid)
            .unwrap()
            .unwrap()
            .status,
        ThreadStatus::Error,
        "stray PromptCompleted while Idle after Error must not clobber Error status"
    );
    assert!(
        engine
            .runtime
            .lock()
            .unwrap()
            .pending_permissions
            .is_empty(),
        "stray PromptCompleted while Idle must still prune pending_permissions"
    );

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
    engine.shutdown().await;
}
