use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpPermissionOption, AcpSessionCapabilities, AcpSessionInfo,
    AcpSpawnConfig, AgentDriver, AgentDriverError, AgentDriverFactory, DriverEvent,
    PermissionDecision, PermissionPolicyPort, PolicyDecision, SessionId as AcpSessionId,
    ThreadId as AcpThreadId, ToolInvocationRequest,
};
use grein_core::model::{
    AnchorId, AuthorRole, ConversationNode, Thread, ThreadId, ThreadKind, ThreadStatus,
};
use grein_core::port::dto::TuiEngineEvent;
use grein_core::storage::sqlite::SqliteStorage;
use serde_json::json;
use tokio::sync::{mpsc, oneshot, Notify};
use tokio::time::timeout;

use super::super::ports::{AgentTurnPort, ThreadUseCasePort};
use super::super::types::{parse_typed_id, PermissionDecisionPayload, RegisteredAgentProvider};
use super::listener::spawn_session_listener;
use super::listener_unsolicited::UnsolicitedActivityTracker;
use super::{EngineDependencies, InProcessEngine, SessionListenerCmd};
use crate::subagent_watch::NoopSubagentObserver;

struct RemediationStubDriver {
    running: AtomicBool,
    subscribers: Mutex<HashMap<String, Vec<mpsc::UnboundedSender<DriverEvent>>>>,
    next_session_seq: AtomicUsize,
    closed_sessions: Mutex<Vec<String>>,
    prompt_responded: Mutex<Vec<(serde_json::Value, Option<String>)>>,
    hang_prompts: AtomicBool,
    prompt_entered: Arc<Notify>,
    init_entered: Option<Arc<Notify>>,
    init_block: Option<Arc<Notify>>,
    shutdown_delay: Duration,
    shutdown_completed: AtomicBool,
    perm_response_delay: Mutex<Option<Duration>>,
}

impl RemediationStubDriver {
    fn new() -> Self {
        Self {
            running: AtomicBool::new(true),
            subscribers: Mutex::new(HashMap::new()),
            next_session_seq: AtomicUsize::new(1),
            closed_sessions: Mutex::new(Vec::new()),
            prompt_responded: Mutex::new(Vec::new()),
            hang_prompts: AtomicBool::new(false),
            prompt_entered: Arc::new(Notify::new()),
            init_entered: None,
            init_block: None,
            shutdown_delay: Duration::ZERO,
            shutdown_completed: AtomicBool::new(false),
            perm_response_delay: Mutex::new(None),
        }
    }

    fn emit(&self, session_id: &str, ev: DriverEvent) {
        if let Some(list) = self.subscribers.lock().unwrap().get(session_id) {
            for tx in list {
                let _ = tx.send(ev.clone());
            }
        }
    }
}

#[async_trait]
impl AgentDriver for RemediationStubDriver {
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
            agent_name: Some("remediation-stub".into()),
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
        let seq = self.next_session_seq.fetch_add(1, Ordering::SeqCst);
        Ok(AcpSessionInfo {
            session_id: format!("rem-sess-{seq}"),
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
        request_id: serde_json::Value,
        option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        let delay = *self.perm_response_delay.lock().unwrap();
        if let Some(d) = delay {
            tokio::time::sleep(d).await;
        }
        self.prompt_responded
            .lock()
            .unwrap()
            .push((request_id, option_id.map(str::to_string)));
        Ok(())
    }

    async fn cancel_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
        self.closed_sessions
            .lock()
            .unwrap()
            .push(session_id.to_string());
        self.subscribers.lock().unwrap().remove(session_id);
        Ok(())
    }

    fn subscribe_session(&self, session_id: &str) -> mpsc::UnboundedReceiver<DriverEvent> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.subscribers
            .lock()
            .unwrap()
            .entry(session_id.to_string())
            .or_default()
            .push(tx);
        rx
    }

    async fn submit_prompt(&self, session_id: &str, prompt: &str) -> Result<(), AgentDriverError> {
        self.prompt_entered.notify_waiters();
        if self.hang_prompts.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
            unreachable!();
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
        if !self.shutdown_delay.is_zero() {
            tokio::time::sleep(self.shutdown_delay).await;
        }
        self.running.store(false, Ordering::SeqCst);
        self.shutdown_completed.store(true, Ordering::SeqCst);
        Ok(())
    }
}

struct StubFactory {
    driver: Arc<RemediationStubDriver>,
}

#[async_trait]
impl AgentDriverFactory for StubFactory {
    async fn spawn(&self, _cfg: &AcpSpawnConfig) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.driver) as Arc<dyn AgentDriver>)
    }
}

struct FixedDecisionPolicy(PolicyDecision);

impl PermissionPolicyPort for FixedDecisionPolicy {
    fn evaluate(&self, _request: &ToolInvocationRequest) -> PolicyDecision {
        self.0
    }

    fn evaluate_scoped(
        &self,
        _session_id: &AcpSessionId,
        _thread_id: &AcpThreadId,
        _request: &ToolInvocationRequest,
    ) -> PolicyDecision {
        self.0
    }

    fn record_decision(
        &self,
        _session_id: &AcpSessionId,
        _thread_id: &AcpThreadId,
        _request: &ToolInvocationRequest,
        _decision: PermissionDecision,
    ) {
    }
}

fn build_engine(
    temp_dir: &Path,
    driver: Arc<RemediationStubDriver>,
    policy: Option<Arc<dyn PermissionPolicyPort>>,
) -> Arc<InProcessEngine> {
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let provider = RegisteredAgentProvider {
        id: "rem-stub".into(),
        plugin_id: "agent.rem-stub".into(),
        display_name: "RemStub".into(),
        kind: "acp".into(),
        available: true,
        executable: Some("/bin/rem-stub".into()),
        args: Vec::new(),
        auth_method: None,
        install_hint: None,
        driver_factory: Arc::new(StubFactory { driver }),
        subagent_observer: Arc::new(NoopSubagentObserver::new()),
        quota_provider: None,
    };
    let mut deps = EngineDependencies::for_storage(storage, temp_dir.to_path_buf(), None);
    deps.providers = vec![provider];
    deps.policy = policy;
    Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"))
}

fn make_perm_event(session_id: &str, request_id: &str, kind: Option<&str>) -> DriverEvent {
    DriverEvent::PermissionRequested {
        session_id: session_id.to_string(),
        request_id: json!(request_id),
        tool_call_id: format!("tc-{request_id}"),
        tool_name: "edit_file".into(),
        title: "Edit file".into(),
        args: json!({"path": "foo.rs"}),
        kind: kind.map(str::to_string),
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
    }
}

#[tokio::test]
async fn hydrated_thread_preserves_status_in_group_and_thread_created_events() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let mut rx = engine.subscribe_tui_events();
    let root = ConversationNode::new_root(AuthorRole::System, "");
    engine.runtime.storage.insert_node(&root).expect("node");
    let mut thread = Thread::new(
        ThreadId::new(),
        root.id,
        AnchorId::new(),
        root.id,
        ThreadStatus::Streaming,
    );
    thread.title = "StreamingThread".to_string();
    thread.kind = ThreadKind::Agent;
    engine
        .runtime
        .storage
        .insert_thread(&thread)
        .expect("thread");

    engine
        .runtime
        .emit_thread_created_with_turns(&thread, false, Vec::new())
        .await
        .expect("emit_thread_created_with_turns");

    let mut group = Thread::new(
        ThreadId::new(),
        root.id,
        AnchorId::new(),
        root.id,
        ThreadStatus::Error,
    );
    group.title = "ErrorGroup".to_string();
    group.kind = ThreadKind::Group;
    engine.runtime.emit_group_created(&group);

    let mut seen = HashMap::new();
    while let Ok(ev) = rx.try_recv() {
        if let TuiEngineEvent::ThreadCreated { thread } = ev {
            seen.insert(thread.id, thread.status);
        }
    }
    assert_eq!(
        seen.get(&thread.id.0.to_string()),
        Some(&ThreadStatus::Streaming)
    );
    assert_eq!(
        seen.get(&group.id.0.to_string()),
        Some(&ThreadStatus::Error)
    );
}

#[tokio::test]
async fn unsolicited_permission_early_returns_rearm_quiet_timer() {
    let temp = tempfile::tempdir().expect("tempdir");
    for decision in [PolicyDecision::Allow, PolicyDecision::Deny] {
        let driver = Arc::new(RemediationStubDriver::new());
        let engine = build_engine(
            temp.path(),
            Arc::clone(&driver),
            Some(Arc::new(FixedDecisionPolicy(decision))),
        );
        engine.set_test_quiet_timeout(Duration::from_millis(40));
        let main = engine.ensure_main_thread().await.expect("main");
        let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
        let leaf = engine
            .runtime
            .storage
            .get_thread(&tid)
            .unwrap()
            .unwrap()
            .active_leaf_id;
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let mut tui_rx = engine.subscribe_tui_events();

        let _handle = spawn_session_listener(
            Arc::clone(&engine.runtime),
            tid,
            main.thread_id.clone(),
            "sess-early".into(),
            Arc::clone(&driver) as Arc<dyn AgentDriver>,
            leaf,
            ev_rx,
            cmd_rx,
        );

        ev_tx
            .send(DriverEvent::StreamChunk {
                session_id: "sess-early".into(),
                text: "unsolicited chunk".into(),
                parent_tool_use_id: None,
            })
            .unwrap();
        ev_tx
            .send(make_perm_event("sess-early", "perm-early", None))
            .unwrap();

        timeout(Duration::from_secs(2), async {
            while let Some(ev) = tui_rx.recv().await {
                if matches!(ev, TuiEngineEvent::TurnCompleted { ref thread_id, .. } if thread_id == &main.thread_id) {
                    return;
                }
            }
            panic!("channel closed before TurnCompleted");
        })
        .await
        .expect("unsolicited turn must finalize via quiet timer after policy early return");

        assert_eq!(driver.prompt_responded.lock().unwrap().len(), 1);
        drop(cmd_tx);
    }
}

#[tokio::test]
async fn idle_permission_prompt_user_and_deny_restores_waiting_and_completes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver = Arc::new(RemediationStubDriver::new());
    let engine = build_engine(
        temp.path(),
        Arc::clone(&driver),
        Some(Arc::new(FixedDecisionPolicy(PolicyDecision::PromptUser))),
    );
    engine.set_test_quiet_timeout(Duration::from_millis(40));
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf = engine
        .runtime
        .storage
        .get_thread(&tid)
        .unwrap()
        .unwrap()
        .active_leaf_id;
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let mut tui_rx = engine.subscribe_tui_events();

    {
        let mut state = engine.runtime.lock().unwrap();
        state.active_acp_sessions.insert(
            main.thread_id.clone(),
            super::ActiveAcpSession {
                provider_id: "rem-stub".into(),
                driver_scope_key: "default".into(),
                session_id: "sess-idle-perm".into(),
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
                commands_notify: Arc::new(tokio::sync::Notify::new()),
                listener_handle: None,
            },
        );
    }

    let _handle = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "sess-idle-perm".into(),
        Arc::clone(&driver) as Arc<dyn AgentDriver>,
        leaf,
        ev_rx,
        cmd_rx,
    );

    ev_tx
        .send(make_perm_event("sess-idle-perm", "perm-idle-1", None))
        .unwrap();

    let req_id = timeout(Duration::from_secs(2), async {
        while let Some(ev) = tui_rx.recv().await {
            if let TuiEngineEvent::PermissionRequested { request_id, .. } = ev {
                return request_id;
            }
        }
        panic!("missing PermissionRequested");
    })
    .await
    .expect("PermissionRequested");

    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&tid)
            .unwrap()
            .unwrap()
            .status,
        ThreadStatus::PermissionRequired
    );

    engine
        .resolve_permission(PermissionDecisionPayload::simple(req_id, false))
        .await
        .expect("deny permission");

    let mut saw_waiting = false;
    let mut saw_completed = false;
    timeout(Duration::from_secs(2), async {
        while let Some(ev) = tui_rx.recv().await {
            match ev {
                TuiEngineEvent::ThreadStatusChanged {
                    ref thread_id,
                    ref status,
                } if thread_id == &main.thread_id && status == "waiting" => {
                    saw_waiting = true;
                }
                TuiEngineEvent::TurnCompleted { ref thread_id, .. }
                    if thread_id == &main.thread_id =>
                {
                    saw_completed = true;
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("deny must restore waiting and rearm quiet completion");
    assert!(saw_waiting, "deny must emit waiting status before idle");
    assert!(saw_completed, "deny must rearm unsolicited quiet timer");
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

#[tokio::test]
async fn cancel_solicited_returns_true_after_prompt_completed_race() {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver = Arc::new(RemediationStubDriver::new());
    let engine = build_engine(temp.path(), Arc::clone(&driver), None);
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf = engine
        .runtime
        .storage
        .get_thread(&tid)
        .unwrap()
        .unwrap()
        .active_leaf_id;
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();

    let _handle = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "sess-race".into(),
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
        .send(DriverEvent::StreamChunk {
            session_id: "sess-race".into(),
            text: "finished".into(),
            parent_tool_use_id: None,
        })
        .unwrap();
    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "sess-race".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        })
        .unwrap();

    let completed_leaf = timeout(Duration::from_secs(2), done_rx)
        .await
        .expect("done_rx")
        .expect("recv")
        .expect("ok leaf");
    assert_ne!(completed_leaf, leaf);

    let (cancel_ack_tx, cancel_ack_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::CancelSolicited {
            ack_tx: cancel_ack_tx,
        })
        .unwrap();
    let already_emitted = timeout(Duration::from_secs(2), cancel_ack_rx)
        .await
        .expect("cancel_ack")
        .expect("ack");
    assert!(
        already_emitted,
        "CancelSolicited after PromptCompleted must report already_emitted = true"
    );
}

#[tokio::test]
async fn forced_hang_abort_invalidates_wedged_session_against_delayed_prompt_completed() {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver = Arc::new(RemediationStubDriver::new());
    driver.hang_prompts.store(true, Ordering::SeqCst);
    let engine = build_engine(temp.path(), Arc::clone(&driver), None);
    engine.set_test_cancel_grace_timeout(Duration::from_millis(60));
    let main = engine.ensure_main_thread().await.expect("main");

    let eng_turn = Arc::clone(&engine);
    let main_id = main.thread_id.clone();
    let hung = tokio::spawn(async move { eng_turn.send_turn_for_thread(&main_id, "hang").await });
    timeout(Duration::from_secs(2), driver.prompt_entered.notified())
        .await
        .expect("prompt entered");

    timeout(Duration::from_secs(2), engine.cancel_turn(&main.thread_id))
        .await
        .expect("cancel_turn bounded")
        .expect("cancel ok");
    timeout(Duration::from_secs(1), hung)
        .await
        .expect("hung unwind")
        .expect("join")
        .expect("turn cancelled cleanly");

    assert!(
        !engine
            .runtime
            .lock()
            .unwrap()
            .active_acp_sessions
            .contains_key(&main.thread_id),
        "wedged session must be removed from active_acp_sessions"
    );
    assert_eq!(
        driver.closed_sessions.lock().unwrap().as_slice(),
        &["rem-sess-1".to_string()],
        "wedged session must be closed"
    );

    // Delayed PromptCompleted on the aborted session must not terminate a new turn.
    let eng_turn2 = Arc::clone(&engine);
    let main_id2 = main.thread_id.clone();
    let second =
        tokio::spawn(async move { eng_turn2.send_turn_for_thread(&main_id2, "next").await });
    timeout(Duration::from_secs(2), driver.prompt_entered.notified())
        .await
        .expect("second prompt entered");
    driver.emit(
        "rem-sess-1",
        DriverEvent::PromptCompleted {
            session_id: "rem-sess-1".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        },
    );
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        !second.is_finished(),
        "delayed PromptCompleted on aborted session must be ignored"
    );

    driver.emit(
        "rem-sess-2",
        DriverEvent::StreamChunk {
            session_id: "rem-sess-2".into(),
            text: "fresh reply".into(),
            parent_tool_use_id: None,
        },
    );
    driver.emit(
        "rem-sess-2",
        DriverEvent::PromptCompleted {
            session_id: "rem-sess-2".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        },
    );
    timeout(Duration::from_secs(2), second)
        .await
        .expect("second turn finished")
        .expect("join")
        .expect("second turn ok");
    let transcript = engine.get_thread_transcript(&main.thread_id).await.unwrap();
    assert_eq!(
        transcript.last().map(|t| t.content.as_str()),
        Some("fresh reply")
    );

    engine.shutdown().await;
}

#[tokio::test]
async fn shutdown_driver_for_scope_waits_for_scope_gate_and_grace_period() {
    let init_entered = Arc::new(Notify::new());
    let init_block = Arc::new(Notify::new());
    let mut d = RemediationStubDriver::new();
    d.init_entered = Some(Arc::clone(&init_entered));
    d.init_block = Some(Arc::clone(&init_block));
    d.shutdown_delay = Duration::from_millis(350);
    let driver = Arc::new(d);

    let temp = tempfile::tempdir().expect("tempdir");
    let engine = build_engine(temp.path(), Arc::clone(&driver), None);
    let provider = engine
        .runtime
        .driver_registry
        .get("rem-stub")
        .expect("provider");
    let cfg = AcpSpawnConfig::new("/bin/rem-stub", Vec::<String>::new());

    let prov_spawn = Arc::clone(provider);
    let rt_spawn = Arc::clone(&engine.runtime);
    let spawn_task = tokio::spawn(async move {
        let seq = rt_spawn.driver_registry.next_generation_seq();
        prov_spawn
            .ensure_driver_with_caps("scope-wt-1", &cfg, seq)
            .await
    });
    timeout(Duration::from_secs(2), init_entered.notified())
        .await
        .expect("init entered");

    let prov_sd = Arc::clone(provider);
    let sd_task = tokio::spawn(async move {
        prov_sd.shutdown_driver_for_scope("scope-wt-1").await;
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        !sd_task.is_finished(),
        "shutdown_driver_for_scope must wait on scope_gate"
    );

    init_block.notify_waiters();
    timeout(Duration::from_secs(2), spawn_task)
        .await
        .expect("spawn join")
        .expect("join ok")
        .expect("ensure ok");
    timeout(Duration::from_secs(3), sd_task)
        .await
        .expect("shutdown join")
        .expect("join ok");

    assert!(
        driver.shutdown_completed.load(Ordering::SeqCst),
        "shutdown timeout must allow >= SHUTDOWN_GRACE completion"
    );
    assert!(
        !provider.acp_drivers.lock().await.contains_key("scope-wt-1"),
        "newly spawned driver must be removed and not orphaned"
    );
}

#[test]
fn unsolicited_activity_tracker_ignores_empty_ids_and_prunes_child_tools() {
    let mut tracker = UnsolicitedActivityTracker::default();
    let observer = NoopSubagentObserver::new();

    tracker.on_tool_call("", "Bash", None, None, false);
    assert!(!tracker.has_active_work(&observer, "t1", false));

    tracker.on_tool_call("sa-1", "Task", Some("Agent"), None, false);
    tracker.on_tool_call("child-1", "Read", None, Some("sa-1"), false);
    assert!(tracker.has_active_work(&observer, "t1", false));

    // Parent completes without explicit child update: child tools must be pruned.
    tracker.on_tool_call_update("sa-1", "completed", None);
    assert!(!tracker.has_active_work(&observer, "t1", false));
}

#[tokio::test]
async fn unsolicited_permission_acp_mode_auto_allow_rearms_quiet_timer() {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver = Arc::new(RemediationStubDriver::new());
    let engine = build_engine(
        temp.path(),
        Arc::clone(&driver),
        Some(Arc::new(FixedDecisionPolicy(PolicyDecision::PromptUser))),
    );
    engine.set_test_quiet_timeout(Duration::from_millis(40));
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf = engine
        .runtime
        .storage
        .get_thread(&tid)
        .unwrap()
        .unwrap()
        .active_leaf_id;
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let mut tui_rx = engine.subscribe_tui_events();

    {
        let mut state = engine.runtime.lock().unwrap();
        state.active_acp_sessions.insert(
            main.thread_id.clone(),
            super::ActiveAcpSession {
                provider_id: "rem-stub".into(),
                driver_scope_key: "default".into(),
                session_id: "sess-mode-auto".into(),
                driver_gen: 1,
                supports_image_prompts: false,
                model: None,
                mode: Some("acceptEdits".into()),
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
                commands_notify: Arc::new(tokio::sync::Notify::new()),
                listener_handle: None,
            },
        );
    }

    let _handle = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "sess-mode-auto".into(),
        Arc::clone(&driver) as Arc<dyn AgentDriver>,
        leaf,
        ev_rx,
        cmd_rx,
    );

    ev_tx
        .send(DriverEvent::StreamChunk {
            session_id: "sess-mode-auto".into(),
            text: "editing".into(),
            parent_tool_use_id: None,
        })
        .unwrap();
    ev_tx
        .send(make_perm_event(
            "sess-mode-auto",
            "perm-edit-1",
            Some("edit"),
        ))
        .unwrap();

    timeout(Duration::from_secs(2), async {
        while let Some(ev) = tui_rx.recv().await {
            if matches!(ev, TuiEngineEvent::TurnCompleted { ref thread_id, .. } if thread_id == &main.thread_id) {
                return;
            }
        }
        panic!("channel closed before TurnCompleted");
    })
    .await
    .expect("unsolicited turn must finalize via quiet timer after ACP mode auto-allow");

    assert_eq!(driver.prompt_responded.lock().unwrap().len(), 1);
    drop(cmd_tx);
}

#[tokio::test]
async fn abort_hung_turn_waits_for_slow_permission_cancel_and_ack_above_500ms() {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver = Arc::new(RemediationStubDriver::new());
    *driver.perm_response_delay.lock().unwrap() = Some(Duration::from_millis(650));
    let engine = build_engine(temp.path(), Arc::clone(&driver), None);
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: grein_core::model::NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let mut rx = engine.subscribe_tui_events();

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let driver_for_ack = Arc::clone(&driver);
    let ack_task = tokio::spawn(async move {
        if let Some(SessionListenerCmd::CancelSolicited { ack_tx }) = cmd_rx.recv().await {
            assert_eq!(
                *driver_for_ack.prompt_responded.lock().unwrap(),
                vec![(json!(77), None)],
                "abort_hung_turn must await permission cancel before sending CancelSolicited"
            );
            tokio::time::sleep(Duration::from_millis(650)).await;
            let _ = ack_tx.send(true);
        }
    });
    engine.runtime.lock().unwrap().active_acp_sessions.insert(
        main.thread_id.clone(),
        super::ActiveAcpSession {
            provider_id: "stub".into(),
            driver_scope_key: "default".into(),
            session_id: "s-slow-abort".into(),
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
    engine.runtime.lock().unwrap().pending_permissions.insert(
        "s-slow-abort:77".into(),
        super::PendingPermissionRecord {
            driver: Arc::clone(&driver) as Arc<dyn AgentDriver>,
            json_rpc_id: json!(77),
            options: Vec::new(),
            session_id: "s-slow-abort".into(),
            thread_id: main.thread_id.clone(),
            request: grein_acp::ToolInvocationRequest::new("bash", json!({})),
            policy_gate: None,
        },
    );
    let handle = super::ActiveSessionHandle {
        session_id: "s-slow-abort".into(),
        driver_gen: 1,
        supports_image_prompts: false,
        cmd_tx,
    };
    let mut submit_handle = tokio::spawn(std::future::pending::<
        Result<(), grein_acp::AgentDriverError>,
    >());
    let (_done_tx, mut done_rx) = oneshot::channel();
    engine
        .agent_turn_service
        .abort_hung_turn(
            tid,
            &main.thread_id,
            leaf,
            &handle,
            &mut submit_handle,
            &mut done_rx,
        )
        .await
        .expect("abort ok");
    ack_task.await.unwrap();

    assert_eq!(
        *driver.prompt_responded.lock().unwrap(),
        vec![(json!(77), None)]
    );
    assert!(driver.closed_sessions.lock().unwrap().is_empty());
    let mut saw_cancelled = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, TuiEngineEvent::TurnCancelled { .. }) {
            saw_cancelled = true;
        }
    }
    assert!(!saw_cancelled);
    assert!(
        super::listener_meta::LISTENER_CANCEL_ACK_TIMEOUT
            > super::listener_meta::PERMISSION_CANCEL_TIMEOUT,
        "listener cancel ack timeout must exceed inner permission cancel timeout"
    );
}
