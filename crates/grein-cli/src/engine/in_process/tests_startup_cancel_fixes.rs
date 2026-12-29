use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpConfigChoice, AcpConfigOption, AcpInitializeResult, AcpSessionCapabilities, AcpSessionInfo,
    AcpSpawnConfig, AgentDriver, AgentDriverError, AgentDriverFactory, DriverEvent,
};
use grein_core::model::{NodeId, ThreadId, ThreadStatus};
use grein_core::port::dto::TuiEngineEvent;
use grein_core::profiles::{IsolationBackend, ProfileConfig};
use grein_core::storage::sqlite::SqliteStorage;
use tokio::sync::{mpsc, Notify};
use tokio::time::timeout;

use super::super::ports::{
    AgentIsolationPort, AgentTurnPort, IsolationBackendKey, PreparedSpawn, ThreadUseCasePort,
};
use super::super::types::{parse_typed_id, RegisteredAgentProvider};
use super::{ActiveAcpSession, EngineDependencies, InProcessEngine, SessionListenerCmd};
use crate::subagent_watch::NoopSubagentObserver;

pub(super) struct StartupCancelStubDriver {
    running: AtomicBool,
    subscribers: Mutex<HashMap<String, mpsc::UnboundedSender<DriverEvent>>>,
    pub(super) prompt_count: AtomicUsize,
    config_entered: Option<Arc<Notify>>,
    config_block: Option<Arc<Notify>>,
    config_calls: Mutex<Vec<(String, String)>>,
    block_config_first_call: AtomicBool,
}

impl StartupCancelStubDriver {
    pub(super) fn new() -> Self {
        Self {
            running: AtomicBool::new(true),
            subscribers: Mutex::new(HashMap::new()),
            prompt_count: AtomicUsize::new(0),
            config_entered: None,
            config_block: None,
            config_calls: Mutex::new(Vec::new()),
            block_config_first_call: AtomicBool::new(true),
        }
    }

    fn emit(&self, session_id: &str, ev: DriverEvent) {
        if let Some(tx) = self.subscribers.lock().unwrap().get(session_id) {
            let _ = tx.send(ev);
        }
    }
}

#[async_trait]
impl AgentDriver for StartupCancelStubDriver {
    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult {
            protocol_version: 1,
            agent_name: Some("startup-stub".into()),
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
            session_id: "startup-sess-1".into(),
            config_options: vec![AcpConfigOption {
                id: "model".into(),
                name: "Model".into(),
                category: Some("model".into()),
                current_value: "initial-model".into(),
                options: vec![
                    AcpConfigChoice {
                        value: "initial-model".into(),
                        name: "Initial".into(),
                        description: None,
                    },
                    AcpConfigChoice {
                        value: "desired-model".into(),
                        name: "Desired".into(),
                        description: None,
                    },
                ],
            }],
            ..AcpSessionInfo::default()
        })
    }

    async fn set_config_option(
        &self,
        _session_id: &str,
        config_id: &str,
        value: &str,
    ) -> Result<Vec<AcpConfigOption>, AgentDriverError> {
        self.config_calls
            .lock()
            .unwrap()
            .push((config_id.to_string(), value.to_string()));
        if self.block_config_first_call.swap(false, Ordering::SeqCst) {
            if let Some(ref entered) = self.config_entered {
                entered.notify_waiters();
            }
            if let Some(ref block) = self.config_block {
                block.notified().await;
            }
        }
        Ok(vec![AcpConfigOption {
            id: config_id.to_string(),
            name: "Model".into(),
            category: Some("model".into()),
            current_value: value.to_string(),
            options: Vec::new(),
        }])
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

pub(super) struct StartupStubFactory {
    pub(super) driver: Arc<StartupCancelStubDriver>,
}

#[async_trait]
impl AgentDriverFactory for StartupStubFactory {
    async fn spawn(&self, _cfg: &AcpSpawnConfig) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.driver) as Arc<dyn AgentDriver>)
    }
}

pub(super) fn build_startup_engine(
    temp_dir: &Path,
    driver: Arc<StartupCancelStubDriver>,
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
        driver_factory: Arc::new(StartupStubFactory { driver }),
        subagent_observer: Arc::new(NoopSubagentObserver::new()),
        quota_provider: None,
    };
    let mut deps = EngineDependencies::for_storage(storage, temp_dir.to_path_buf(), None);
    deps.providers = vec![provider];
    Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"))
}

struct BlockingIsolation {
    prep_entered: Arc<Notify>,
    unblock: Arc<(Mutex<bool>, Condvar)>,
    torn_down: Arc<Mutex<Vec<String>>>,
}

impl AgentIsolationPort for BlockingIsolation {
    fn prepare_spawn(
        &self,
        _profile: &ProfileConfig,
        _scope_key: &str,
        _workspace_dir: &Path,
        base_spawn: AcpSpawnConfig,
        _state_dir: &Path,
    ) -> Result<PreparedSpawn, String> {
        self.prep_entered.notify_waiters();
        let (lock, cv) = &*self.unblock;
        let mut ready = lock.lock().unwrap();
        while !*ready {
            ready = cv.wait(ready).unwrap();
        }
        Ok(PreparedSpawn {
            spawn_config: base_spawn,
            mcp_servers: Vec::new(),
            pod_name: None,
            session_cwd: None,
        })
    }

    fn teardown_scope(&self, scope_key: &str) -> Result<(), String> {
        self.torn_down.lock().unwrap().push(scope_key.to_string());
        Ok(())
    }
}

#[tokio::test]
async fn bug3_startup_cancel_pre_registration_and_post_clear_windows() {
    let temp = tempfile::tempdir().expect("tempdir");
    // 3a: Immediate cancel right after enqueue_thread_turn (before tokio::spawn runs).
    let driver = Arc::new(StartupCancelStubDriver::new());
    let engine = build_startup_engine(temp.path(), Arc::clone(&driver));
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let mut rx = engine.subscribe_tui_events();

    let enq = engine
        .enqueue_thread_turn(&main.thread_id, "cancel immediately", &[])
        .await
        .expect("enqueue");
    assert!(enq.started);
    engine
        .cancel_turn(&main.thread_id)
        .await
        .expect("immediate cancel");

    timeout(Duration::from_secs(2), async {
        loop {
            if matches!(rx.recv().await, Some(TuiEngineEvent::TurnCancelled { .. })) {
                break;
            }
        }
    })
    .await
    .expect("TurnCancelled emitted on immediate cancel");
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(
        driver.prompt_count.load(Ordering::SeqCst),
        0,
        "submit_prompt must not run when cancel_turn happens right after enqueue"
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

    // 3c: Immediate steer_thread_turn right after enqueue_thread_turn (before tokio::spawn runs) cancels first and runs steer turn.
    engine
        .resume_turn_queue(&main.thread_id)
        .await
        .expect("resume");
    let enq_steer = engine
        .enqueue_thread_turn(&main.thread_id, "cancelled-by-immediate-steer", &[])
        .await
        .expect("enqueue before steer");
    assert!(enq_steer.started);
    let steer_res = engine
        .steer_thread_turn(&main.thread_id, "winning-steer", &[])
        .await
        .expect("immediate steer");
    assert!(!steer_res.started);

    timeout(Duration::from_secs(2), async {
        let mut saw_cancel = false;
        let mut saw_steer_chunk = false;
        while !(saw_cancel && saw_steer_chunk) {
            match rx.recv().await {
                Some(TuiEngineEvent::TurnCancelled { .. }) => saw_cancel = true,
                Some(TuiEngineEvent::StreamChunk { content, .. })
                    if content.contains("ok:winning-steer") =>
                {
                    saw_steer_chunk = true;
                }
                Some(_) => {}
                None => break,
            }
        }
        assert!(saw_cancel && saw_steer_chunk);
    })
    .await
    .expect("immediate steer cancels first turn and completes steer turn");
    assert_eq!(
        driver.prompt_count.load(Ordering::SeqCst),
        1,
        "only the winning steer turn should call submit_prompt"
    );
    engine.shutdown().await;

    // 3b: Post-clear race window: cancel_turn arrives while StartSolicited is awaiting ack_rx.
    let driver2 = Arc::new(StartupCancelStubDriver::new());
    let engine2 = build_startup_engine(temp.path(), Arc::clone(&driver2));
    let main2 = engine2.ensure_main_thread().await.expect("main2");
    let tid2: ThreadId = parse_typed_id(&main2.thread_id).expect("tid2");
    let leaf2: NodeId = parse_typed_id(&main2.active_leaf_id).expect("leaf2");
    let provider = engine2.runtime.driver_registry.get("stub").unwrap().clone();
    let cfg = provider.acp_config(&engine2.runtime.cwd).unwrap();
    let (scope_key, prepared) = engine2
        .runtime
        .prepare_profile_spawn_for_thread(
            &engine2.runtime.storage.get_thread(&tid2).unwrap().unwrap(),
            &cfg,
        )
        .await
        .unwrap();
    let (_drv, drv_gen, _, _) = provider
        .ensure_driver(
            &scope_key,
            &prepared.spawn_config,
            engine2.runtime.driver_registry.next_generation_seq(),
        )
        .await
        .unwrap();

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    {
        let mut state = engine2.runtime.lock().unwrap();
        state.active_acp_sessions.insert(
            main2.thread_id.clone(),
            ActiveAcpSession {
                provider_id: "stub".into(),
                driver_scope_key: scope_key,
                session_id: "startup-sess-1".into(),
                driver_gen: drv_gen,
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
                cmd_tx,
                commands_notify: Arc::new(Notify::new()),
                listener_handle: None,
            },
        );
    }

    let eng2 = Arc::clone(&engine2);
    let m2_id = main2.thread_id.clone();
    let turn_task = tokio::spawn(async move {
        eng2.send_turn_for_thread(&m2_id, "cancel during StartSolicited")
            .await
    });

    let held_ack = loop {
        match timeout(Duration::from_secs(2), cmd_rx.recv())
            .await
            .expect("cmd_rx")
            .expect("open")
        {
            SessionListenerCmd::PrepareSolicited { reply_tx } => {
                let _ = reply_tx.send(leaf2);
            }
            SessionListenerCmd::SyncLeaf(_) => {}
            SessionListenerCmd::StartSolicited { ack_tx, .. } => break ack_tx,
            _ => {}
        }
    };

    engine2
        .cancel_turn(&main2.thread_id)
        .await
        .expect("cancel during StartSolicited");

    let abort_responder = tokio::spawn(async move {
        let mut saw_abort = false;
        while let Ok(Some(cmd)) = timeout(Duration::from_secs(2), cmd_rx.recv()).await {
            if let SessionListenerCmd::AbortSolicited { ack_tx } = cmd {
                let _ = ack_tx.send(false);
                saw_abort = true;
                break;
            }
        }
        drop(held_ack);
        saw_abort
    });

    let res = timeout(Duration::from_secs(2), turn_task)
        .await
        .expect("turn task must abort StartSolicited immediately without hanging on ack_tx")
        .expect("join");
    assert!(res.is_ok());

    let saw_abort = abort_responder.await.expect("abort responder");
    assert!(
        saw_abort,
        "expected AbortSolicited cleanup after StartSolicited cancel"
    );
    assert_eq!(
        driver2.prompt_count.load(Ordering::SeqCst),
        0,
        "submit_prompt must not fire when cancelled during StartSolicited"
    );

    engine2.runtime.lock().unwrap().active_acp_sessions.clear();
    engine2.shutdown().await;
}

#[tokio::test]
async fn bug4_startup_cancel_cleans_partial_acp_session_and_tracks_pod_scope() {
    let temp = tempfile::tempdir().expect("tempdir");

    let cfg_entered = Arc::new(Notify::new());
    let cfg_block = Arc::new(Notify::new());
    let mut d = StartupCancelStubDriver::new();
    d.config_entered = Some(Arc::clone(&cfg_entered));
    d.config_block = Some(Arc::clone(&cfg_block));
    let driver = Arc::new(d);
    let engine = build_startup_engine(temp.path(), Arc::clone(&driver));
    let main = engine.ensure_main_thread().await.expect("main");
    {
        let mut state = engine.runtime.lock().unwrap();
        let mut defaults = HashMap::new();
        defaults.insert("model".to_string(), "desired-model".to_string());
        state.default_config.insert("stub".to_string(), defaults);
    }

    let eng_turn = Arc::clone(&engine);
    let main_id = main.thread_id.clone();
    let t1 = tokio::spawn(async move { eng_turn.send_turn_for_thread(&main_id, "first").await });

    timeout(Duration::from_secs(2), cfg_entered.notified())
        .await
        .expect("entered set_config_option");
    engine.cancel_turn(&main.thread_id).await.expect("cancel");
    timeout(Duration::from_secs(2), t1)
        .await
        .expect("t1 unwind")
        .expect("join")
        .expect("t1 ok");
    cfg_block.notify_waiters();

    assert!(
        !engine
            .runtime
            .lock()
            .unwrap()
            .active_acp_sessions
            .contains_key(&main.thread_id),
        "partial ActiveAcpSession interrupted during desired_config must be removed"
    );

    engine
        .send_turn_for_thread(&main.thread_id, "second")
        .await
        .expect("turn 2");
    let model = engine
        .runtime
        .lock()
        .unwrap()
        .active_acp_sessions
        .get(&main.thread_id)
        .and_then(|s| s.model.clone());
    assert_eq!(model.as_deref(), Some("Desired"));
    assert_eq!(driver.config_calls.lock().unwrap().len(), 2);
    engine.shutdown().await;

    let prep_entered = Arc::new(Notify::new());
    let unblock = Arc::new((Mutex::new(false), Condvar::new()));
    let torn_down = Arc::new(Mutex::new(Vec::new()));
    let isolation = Arc::new(BlockingIsolation {
        prep_entered: Arc::clone(&prep_entered),
        unblock: Arc::clone(&unblock),
        torn_down: Arc::clone(&torn_down),
    });
    let driver2 = Arc::new(StartupCancelStubDriver::new());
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
        driver_factory: Arc::new(StartupStubFactory {
            driver: Arc::clone(&driver2),
        }),
        subagent_observer: Arc::new(NoopSubagentObserver::new()),
        quota_provider: None,
    };
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.providers = vec![provider];
    deps.isolation_backends
        .insert(IsolationBackendKey(IsolationBackend::Host), isolation);
    let engine2 = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine2"));
    let main2 = engine2.ensure_main_thread().await.expect("main2");

    let eng2 = Arc::clone(&engine2);
    let m2 = main2.thread_id.clone();
    let prep_turn =
        tokio::spawn(async move { eng2.send_turn_for_thread(&m2, "prep cancel").await });
    timeout(Duration::from_secs(2), prep_entered.notified())
        .await
        .expect("entered prepare_spawn");
    engine2
        .cancel_turn(&main2.thread_id)
        .await
        .expect("cancel during prep");
    timeout(Duration::from_secs(2), prep_turn)
        .await
        .expect("prep_turn unwind")
        .expect("join")
        .expect("ok");

    {
        let (lock, cv) = &*unblock;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    engine2.shutdown().await;
    assert!(
        !torn_down.lock().unwrap().is_empty(),
        "teardown_scope must be called on shutdown even if cancelled during prepare_spawn"
    );
}
