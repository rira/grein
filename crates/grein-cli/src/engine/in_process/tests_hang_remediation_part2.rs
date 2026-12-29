use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpMcpServer, AcpSessionCapabilities, AcpSessionInfo, AcpSessionOptions,
    AcpSpawnConfig, AgentDriver, AgentDriverError, AgentDriverFactory, DriverEvent,
};
use grein_core::model::{NodeId, ThreadId, ThreadStatus};
use grein_core::port::dto::{AgentSlashCommand, TuiEngineEvent};
use grein_core::storage::sqlite::SqliteStorage;
use tokio::sync::{mpsc, watch, Notify};
use tokio::time::timeout;

use super::super::ports::{AgentTurnPort, ThreadUseCasePort};
use super::super::types::{parse_typed_id, AcpBackendConfig, RegisteredAgentProvider};
use super::{ActiveAcpSession, EngineDependencies, InProcessEngine, SessionListenerCmd};
use crate::skills_discovery::AgentCommandDiscoveryPort;
use crate::subagent_watch::NoopSubagentObserver;

pub(super) struct RecoveryTestDriver {
    pub(super) running: AtomicBool,
    pub(super) subscribers: Mutex<HashMap<String, Vec<mpsc::UnboundedSender<DriverEvent>>>>,
    pub(super) next_session_seq: AtomicUsize,
    pub(super) resume_enabled: bool,
    pub(super) resume_calls: Mutex<Vec<String>>,
    pub(super) resume_fail: AtomicBool,
    pub(super) closed_sessions: Mutex<Vec<String>>,
    pub(super) cancel_calls: Mutex<Vec<String>>,
    pub(super) hang_close: AtomicBool,
    pub(super) hang_set_config: AtomicBool,
    pub(super) hang_submit: AtomicBool,
    pub(super) no_prompt_completed: AtomicBool,
    pub(super) stream_after_submit: AtomicBool,
    pub(super) submit_delay: Mutex<Option<Duration>>,
    pub(super) shutdown_called: AtomicBool,
    pub(super) panic_next_new_session: AtomicBool,
    pub(super) prompt_entered: Arc<Notify>,
    pub(super) new_session_entered: Arc<Notify>,
    pub(super) new_session_block: Option<Arc<Notify>>,
}

impl RecoveryTestDriver {
    pub(super) fn new() -> Self {
        Self {
            running: AtomicBool::new(true),
            subscribers: Mutex::new(HashMap::new()),
            next_session_seq: AtomicUsize::new(1),
            resume_enabled: false,
            resume_calls: Mutex::new(Vec::new()),
            resume_fail: AtomicBool::new(false),
            closed_sessions: Mutex::new(Vec::new()),
            cancel_calls: Mutex::new(Vec::new()),
            hang_close: AtomicBool::new(false),
            hang_set_config: AtomicBool::new(false),
            hang_submit: AtomicBool::new(false),
            no_prompt_completed: AtomicBool::new(false),
            stream_after_submit: AtomicBool::new(false),
            submit_delay: Mutex::new(None),
            shutdown_called: AtomicBool::new(false),
            panic_next_new_session: AtomicBool::new(false),
            prompt_entered: Arc::new(Notify::new()),
            new_session_entered: Arc::new(Notify::new()),
            new_session_block: None,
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
impl AgentDriver for RecoveryTestDriver {
    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult {
            protocol_version: 1,
            agent_name: Some("recovery-test".into()),
            agent_version: Some("1.0".into()),
            supports_system_prompt_append: true,
            supports_image_prompts: false,
            load_session: false,
            session_capabilities: AcpSessionCapabilities {
                resume: self.resume_enabled,
                ..AcpSessionCapabilities::default()
            },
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
        self.new_session_entered.notify_waiters();
        if self.panic_next_new_session.load(Ordering::SeqCst) {
            panic!("simulated queue worker panic in new_session");
        }
        if let Some(ref block) = self.new_session_block {
            block.notified().await;
        }
        let seq = self.next_session_seq.fetch_add(1, Ordering::SeqCst);
        Ok(AcpSessionInfo {
            session_id: format!("rec-sess-{seq}"),
            ..AcpSessionInfo::default()
        })
    }

    async fn resume_session_with_options(
        &self,
        session_id: &str,
        _cwd: &Path,
        _mcp_servers: &[AcpMcpServer],
        _options: &AcpSessionOptions,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        self.resume_calls
            .lock()
            .unwrap()
            .push(session_id.to_string());
        if self.resume_fail.load(Ordering::SeqCst) {
            return Err(AgentDriverError::Protocol("resume failed".into()));
        }
        Ok(AcpSessionInfo {
            session_id: session_id.to_string(),
            ..AcpSessionInfo::default()
        })
    }

    async fn set_config_option(
        &self,
        _session_id: &str,
        _config_id: &str,
        _value: &str,
    ) -> Result<Vec<grein_acp::AcpConfigOption>, AgentDriverError> {
        if self.hang_set_config.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        Ok(Vec::new())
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

    async fn cancel_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
        self.cancel_calls
            .lock()
            .unwrap()
            .push(session_id.to_string());
        Ok(())
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
        if self.hang_close.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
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
        if self.hang_submit.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        let delay = *self.submit_delay.lock().unwrap();
        if let Some(d) = delay {
            tokio::time::sleep(d).await;
        }
        if self.no_prompt_completed.load(Ordering::SeqCst) {
            if self.stream_after_submit.load(Ordering::SeqCst) {
                let tx_list = self
                    .subscribers
                    .lock()
                    .unwrap()
                    .get(session_id)
                    .cloned()
                    .unwrap_or_default();
                let sid = session_id.to_string();
                tokio::spawn(async move {
                    for i in 0..20 {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        for tx in &tx_list {
                            let _ = tx.send(DriverEvent::StreamChunk {
                                session_id: sid.clone(),
                                text: format!("tick-{i} "),
                                parent_tool_use_id: None,
                            });
                        }
                    }
                });
            }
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
        self.shutdown_called.store(true, Ordering::SeqCst);
        Ok(())
    }
}

struct RecoveryFactory {
    driver: Arc<RecoveryTestDriver>,
}

#[async_trait]
impl AgentDriverFactory for RecoveryFactory {
    async fn spawn(&self, _cfg: &AcpSpawnConfig) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.driver) as Arc<dyn AgentDriver>)
    }
}

struct BlockingDiscovery {
    entered_tx: watch::Sender<bool>,
    release_rx: watch::Receiver<bool>,
}

impl AgentCommandDiscoveryPort for BlockingDiscovery {
    fn discover_commands(
        &self,
        _provider_hint: Option<&str>,
        _workspace_cwd: Option<&Path>,
    ) -> Vec<AgentSlashCommand> {
        let _ = self.entered_tx.send(true);
        let mut rx = self.release_rx.clone();
        if !*rx.borrow() {
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                let _ = rt.block_on(tokio::time::timeout(
                    Duration::from_secs(5),
                    rx.wait_for(|v| *v),
                ));
            }
        }
        Vec::new()
    }
}

pub(super) fn build_recovery_engine(
    temp_dir: &Path,
    driver: Arc<RecoveryTestDriver>,
    session_rpc_timeout: Option<Duration>,
    discovery: Option<Arc<dyn AgentCommandDiscoveryPort>>,
) -> Arc<InProcessEngine> {
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let provider = RegisteredAgentProvider {
        id: "rec-prov".into(),
        plugin_id: "agent.rec-prov".into(),
        display_name: "RecProv".into(),
        kind: "acp".into(),
        available: true,
        executable: Some("/bin/rec-prov".into()),
        args: Vec::new(),
        auth_method: None,
        install_hint: None,
        driver_factory: Arc::new(RecoveryFactory { driver }),
        subagent_observer: Arc::new(NoopSubagentObserver::new()),
        quota_provider: None,
    };
    let mut deps = EngineDependencies::for_storage(storage, temp_dir.to_path_buf(), None);
    deps.providers = vec![provider];
    deps.session_rpc_timeout = session_rpc_timeout;
    deps.command_discovery = discovery;
    Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"))
}

pub(super) fn insert_active_session(
    engine: &InProcessEngine,
    thread_id: &str,
    provider_id: &str,
    scope_key: &str,
    session_id: &str,
    driver_gen: u64,
    cmd_tx: mpsc::UnboundedSender<SessionListenerCmd>,
) {
    let mut state = engine.runtime.lock().unwrap();
    state.active_acp_sessions.insert(
        thread_id.to_string(),
        ActiveAcpSession {
            provider_id: provider_id.into(),
            driver_scope_key: scope_key.into(),
            session_id: session_id.into(),
            driver_gen,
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

#[tokio::test]
async fn invalidate_wedged_session_clears_persisted_acp_session_id_and_skips_resume_on_next_turn() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut d = RecoveryTestDriver::new();
    d.resume_enabled = true;
    let driver = Arc::new(d);
    let engine = build_recovery_engine(temp.path(), Arc::clone(&driver), None, None);
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");

    let provider = engine.runtime.driver_registry.get("rec-prov").unwrap();
    let cfg = AcpSpawnConfig::new("/bin/rec-prov", Vec::<String>::new());
    let (_, dgen, _) = provider
        .ensure_driver_with_caps(
            "default",
            &cfg,
            engine.runtime.driver_registry.next_generation_seq(),
        )
        .await
        .expect("ensure driver");

    engine
        .runtime
        .storage
        .update_thread_acp_session_id(&tid, Some("stale-wedged-sid"))
        .expect("seed acp_session_id");
    let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
    insert_active_session(
        &engine,
        &main.thread_id,
        "rec-prov",
        "default",
        "stale-wedged-sid",
        dgen,
        cmd_tx,
    );

    engine
        .runtime
        .invalidate_wedged_session(&main.thread_id, "stale-wedged-sid", dgen)
        .await;

    let after_invalidate = engine
        .runtime
        .storage
        .get_thread(&tid)
        .unwrap()
        .unwrap()
        .acp_session_id;
    assert_eq!(
        after_invalidate, None,
        "invalidate_wedged_session must clear stale persisted acp_session_id"
    );

    engine
        .send_turn_for_thread(&main.thread_id, "fresh")
        .await
        .expect("next turn ok");
    assert!(
        driver.resume_calls.lock().unwrap().is_empty(),
        "next turn must skip resume after wedged session invalidation"
    );
    let persisted = engine
        .runtime
        .storage
        .get_thread(&tid)
        .unwrap()
        .unwrap()
        .acp_session_id;
    assert_eq!(persisted.as_deref(), Some("rec-sess-1"));
    engine.shutdown().await;
}

#[tokio::test]
async fn wedged_close_session_preserves_shared_driver_with_sibling_and_invalidates_sole_owner_driver(
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver = Arc::new(RecoveryTestDriver::new());
    driver.hang_close.store(true, Ordering::SeqCst);
    let engine = build_recovery_engine(temp.path(), Arc::clone(&driver), None, None);
    let t_a = engine.ensure_main_thread().await.expect("thread A");
    let t_b = engine
        .create_root_thread(Some("Sibling"))
        .await
        .expect("thread B");

    let provider = engine.runtime.driver_registry.get("rec-prov").unwrap();
    let cfg = AcpSpawnConfig::new("/bin/rec-prov", Vec::<String>::new());
    let (_, dgen, _) = provider
        .ensure_driver_with_caps(
            "shared-scope",
            &cfg,
            engine.runtime.driver_registry.next_generation_seq(),
        )
        .await
        .expect("ensure driver");

    let (cmd_tx_a, _cmd_rx_a) = mpsc::unbounded_channel();
    let (cmd_tx_b, _cmd_rx_b) = mpsc::unbounded_channel();
    insert_active_session(
        &engine,
        &t_a.thread_id,
        "rec-prov",
        "shared-scope",
        "sid-a",
        dgen,
        cmd_tx_a,
    );
    insert_active_session(
        &engine,
        &t_b.thread_id,
        "rec-prov",
        "shared-scope",
        "sid-b",
        dgen,
        cmd_tx_b,
    );

    engine
        .runtime
        .invalidate_wedged_session(&t_a.thread_id, "sid-a", dgen)
        .await;
    assert!(
        !engine
            .runtime
            .lock()
            .unwrap()
            .active_acp_sessions
            .contains_key(&t_a.thread_id),
        "wedged thread A must be removed"
    );
    assert!(
        engine
            .runtime
            .lock()
            .unwrap()
            .active_acp_sessions
            .contains_key(&t_b.thread_id),
        "sibling thread B must remain active when close_session times out"
    );
    assert!(
        provider
            .acp_drivers
            .lock()
            .await
            .contains_key("shared-scope"),
        "shared driver must be preserved when sibling session remains"
    );
    assert!(
        !driver.shutdown_called.load(Ordering::SeqCst),
        "shared driver must not be shut down while sibling exists"
    );

    engine
        .runtime
        .invalidate_wedged_session(&t_b.thread_id, "sid-b", dgen)
        .await;
    assert!(
        !provider
            .acp_drivers
            .lock()
            .await
            .contains_key("shared-scope"),
        "sole-owner driver must be invalidated when close_session times out"
    );
    assert!(
        driver.shutdown_called.load(Ordering::SeqCst),
        "sole-owner driver must be shut down on close_session timeout"
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn ensure_acp_session_does_not_persist_acp_session_id_when_activation_aborted_or_fails() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (entered_tx, mut entered_rx) = watch::channel(false);
    let (release_tx, release_rx) = watch::channel(false);
    let discovery = Arc::new(BlockingDiscovery {
        entered_tx,
        release_rx,
    });
    let driver = Arc::new(RecoveryTestDriver::new());
    let engine = build_recovery_engine(
        temp.path(),
        Arc::clone(&driver),
        Some(Duration::from_millis(80)),
        Some(discovery),
    );
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let provider = Arc::clone(engine.runtime.driver_registry.get("rec-prov").unwrap());
    let cfg = AcpBackendConfig {
        command: "/bin/rec-prov".into(),
        args: Vec::new(),
        auth_method: None,
        cwd: temp.path().to_path_buf(),
    };
    let prepared = super::super::ports::PreparedSpawn {
        spawn_config: AcpSpawnConfig::new("/bin/rec-prov", Vec::<String>::new()),
        mcp_servers: Vec::new(),
        pod_name: None,
        session_cwd: None,
    };

    let rt_abort = Arc::clone(&engine.runtime);
    let prov_abort = Arc::clone(&provider);
    let cfg_abort = cfg.clone();
    let prep_abort = prepared.clone();
    let tid_str = main.thread_id.clone();
    let task = tokio::spawn(async move {
        rt_abort
            .ensure_acp_session_for_thread(
                &prov_abort,
                &cfg_abort,
                "default",
                &prep_abort,
                tid,
                &tid_str,
                leaf,
                None,
                false,
            )
            .await
    });
    timeout(Duration::from_secs(2), entered_rx.wait_for(|v| *v))
        .await
        .expect("discovery entered")
        .expect("watch ok");
    task.abort();
    let _ = release_tx.send(true);
    let _ = timeout(Duration::from_secs(2), task)
        .await
        .expect("aborted task join");
    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&tid)
            .unwrap()
            .unwrap()
            .acp_session_id,
        None,
        "aborted activation must not persist unactivated acp_session_id"
    );

    let mut d2 = RecoveryTestDriver::new();
    d2.resume_enabled = true;
    d2.hang_set_config.store(true, Ordering::SeqCst);
    d2.resume_fail.store(true, Ordering::SeqCst);
    let driver2 = Arc::new(d2);
    let engine2 = build_recovery_engine(
        temp.path(),
        Arc::clone(&driver2),
        Some(Duration::from_millis(80)),
        None,
    );
    let main2 = engine2.ensure_main_thread().await.expect("main2");
    let tid2: ThreadId = parse_typed_id(&main2.thread_id).expect("tid2");
    let leaf2: NodeId = parse_typed_id(&main2.active_leaf_id).expect("leaf2");
    engine2
        .runtime
        .storage
        .update_thread_acp_session_id(&tid2, Some("stale-resume-id"))
        .expect("seed stale");
    {
        let mut state = engine2.runtime.lock().unwrap();
        state
            .pending_thread_config
            .entry(main2.thread_id.clone())
            .or_default()
            .insert("model".into(), "m-timeout".into());
    }
    let provider2 = Arc::clone(engine2.runtime.driver_registry.get("rec-prov").unwrap());
    let err = timeout(
        Duration::from_secs(3),
        engine2.runtime.ensure_acp_session_for_thread(
            &provider2,
            &cfg,
            "default",
            &prepared,
            tid2,
            &main2.thread_id,
            leaf2,
            None,
            false,
        ),
    )
    .await
    .expect("activation timeout must return Err instead of hanging");
    assert!(err.is_err(), "activation timeout must return Err");
    assert_eq!(
        engine2
            .runtime
            .storage
            .get_thread(&tid2)
            .unwrap()
            .unwrap()
            .acp_session_id,
        None,
        "failed resume and failed activation must leave acp_session_id cleared"
    );
    engine.shutdown().await;
    engine2.shutdown().await;
}

#[tokio::test]
async fn queue_worker_panic_marks_thread_error_pauses_queue_and_allows_recovery() {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver = Arc::new(RecoveryTestDriver::new());
    driver.panic_next_new_session.store(true, Ordering::SeqCst);
    let engine = build_recovery_engine(temp.path(), Arc::clone(&driver), None, None);
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let mut rx = engine.subscribe_tui_events();

    let first = engine
        .enqueue_thread_turn(&main.thread_id, "turn-1", &[])
        .await
        .expect("enqueue 1");
    assert!(first.started);
    let second = engine
        .enqueue_thread_turn(&main.thread_id, "turn-2", &[])
        .await
        .expect("enqueue 2");
    assert!(!second.started);

    let mut saw_error = false;
    let mut saw_paused = false;
    timeout(Duration::from_secs(3), async {
        while let Some(ev) = rx.recv().await {
            match ev {
                TuiEngineEvent::ThreadError { ref thread_id, .. }
                    if thread_id == &main.thread_id =>
                {
                    saw_error = true;
                }
                TuiEngineEvent::TurnQueueUpdated {
                    ref thread_id,
                    paused,
                    ref queued,
                } if thread_id == &main.thread_id && paused && !queued.is_empty() => {
                    saw_paused = true;
                }
                _ => {}
            }
            if saw_error && saw_paused {
                break;
            }
        }
    })
    .await
    .expect("panic supervisor must mark thread error and pause queue");

    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&tid)
            .unwrap()
            .unwrap()
            .status,
        ThreadStatus::Error
    );

    driver.panic_next_new_session.store(false, Ordering::SeqCst);
    engine
        .resume_turn_queue(&main.thread_id)
        .await
        .expect("resume queue after panic");

    timeout(Duration::from_secs(3), async {
        while let Some(ev) = rx.recv().await {
            if matches!(ev, TuiEngineEvent::TurnCompleted { ref thread_id, .. } if thread_id == &main.thread_id) {
                return;
            }
        }
        panic!("closed before TurnCompleted");
    })
    .await
    .expect("recovery turn must complete after worker panic");

    let transcript = engine.get_thread_transcript(&main.thread_id).await.unwrap();
    assert_eq!(
        transcript.last().map(|t| t.content.as_str()),
        Some("ok:turn-2")
    );
    engine.shutdown().await;
}
