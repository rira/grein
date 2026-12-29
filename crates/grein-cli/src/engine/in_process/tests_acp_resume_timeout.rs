use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpConfigOption, AcpInitializeResult, AcpMcpServer, AcpPermissionOption,
    AcpSessionCapabilities, AcpSessionInfo, AcpSpawnConfig, AgentDriver, AgentDriverError,
    AgentDriverFactory, DriverEvent, ToolInvocationRequest,
};
use grein_core::model::ThreadId;
use grein_core::port::dto::{SubagentSnapshot, SubagentStatus, TuiEngineEvent};
use grein_core::storage::sqlite::SqliteStorage;
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::super::ports::{AgentSessionPort, AgentTurnPort, ThreadUseCasePort};
use super::super::types::{parse_typed_id, EngineError, RegisteredAgentProvider};
use super::{EngineDependencies, InProcessEngine, PendingPermissionRecord};
use crate::subagent_watch::NoopSubagentObserver;

struct StubResumeDriver {
    running: AtomicBool,
    shutdown_called: AtomicBool,
    resume_called: AtomicUsize,
    load_called: AtomicUsize,
    new_session_called: AtomicUsize,
    submit_called: AtomicUsize,
    hang_resume: bool,
    hang_load: bool,
    hang_new_session: bool,
    hang_set_config: bool,
    supports_load: bool,
    resume_session_id_override: Option<String>,
    new_session_id: String,
    aliases: Mutex<Vec<(String, String)>>,
    subscribers: Mutex<HashMap<String, Vec<mpsc::UnboundedSender<DriverEvent>>>>,
}

impl StubResumeDriver {
    fn new(new_session_id: &str) -> Self {
        Self {
            running: AtomicBool::new(true),
            shutdown_called: AtomicBool::new(false),
            resume_called: AtomicUsize::new(0),
            load_called: AtomicUsize::new(0),
            new_session_called: AtomicUsize::new(0),
            submit_called: AtomicUsize::new(0),
            hang_resume: false,
            hang_load: false,
            hang_new_session: false,
            hang_set_config: false,
            supports_load: false,
            resume_session_id_override: None,
            new_session_id: new_session_id.to_string(),
            aliases: Mutex::new(Vec::new()),
            subscribers: Mutex::new(HashMap::new()),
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
impl AgentDriver for StubResumeDriver {
    fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult {
            protocol_version: 1,
            agent_name: Some("resume-timeout-stub".into()),
            agent_version: Some("1.0".into()),
            supports_system_prompt_append: true,
            supports_image_prompts: false,
            load_session: self.supports_load,
            session_capabilities: AcpSessionCapabilities {
                load: self.supports_load,
                resume: true,
                ..Default::default()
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
        self.new_session_called.fetch_add(1, Ordering::SeqCst);
        if self.hang_new_session {
            std::future::pending::<()>().await;
            unreachable!();
        }
        Ok(AcpSessionInfo {
            session_id: self.new_session_id.clone(),
            ..AcpSessionInfo::default()
        })
    }

    async fn load_session(
        &self,
        session_id: &str,
        _cwd: &Path,
        _mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        self.load_called.fetch_add(1, Ordering::SeqCst);
        if self.hang_load {
            std::future::pending::<()>().await;
            unreachable!();
        }
        Ok(AcpSessionInfo {
            session_id: session_id.to_string(),
            ..AcpSessionInfo::default()
        })
    }

    async fn resume_session(
        &self,
        session_id: &str,
        _cwd: &Path,
        _mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        self.resume_called.fetch_add(1, Ordering::SeqCst);
        if self.hang_resume {
            std::future::pending::<()>().await;
            unreachable!();
        }
        let resolved = self
            .resume_session_id_override
            .clone()
            .unwrap_or_else(|| session_id.to_string());
        Ok(AcpSessionInfo {
            session_id: resolved,
            ..AcpSessionInfo::default()
        })
    }

    async fn alias_session(&self, alias_session_id: &str, target_session_id: &str) -> bool {
        self.aliases
            .lock()
            .unwrap()
            .push((alias_session_id.to_string(), target_session_id.to_string()));
        true
    }

    async fn set_config_option(
        &self,
        _session_id: &str,
        config_id: &str,
        value: &str,
    ) -> Result<Vec<AcpConfigOption>, AgentDriverError> {
        if self.hang_set_config {
            std::future::pending::<()>().await;
            unreachable!();
        }
        Ok(vec![AcpConfigOption {
            id: config_id.to_string(),
            name: config_id.to_string(),
            category: None,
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
            .entry(session_id.to_string())
            .or_default()
            .push(tx);
        rx
    }

    async fn submit_prompt(&self, session_id: &str, prompt: &str) -> Result<(), AgentDriverError> {
        self.submit_called.fetch_add(1, Ordering::SeqCst);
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
        self.shutdown_called.store(true, Ordering::SeqCst);
        self.running.store(false, Ordering::SeqCst);
        Ok(())
    }
}

struct SequenceDriverFactory {
    drivers: Mutex<VecDeque<Arc<StubResumeDriver>>>,
    spawn_count: AtomicUsize,
}

impl SequenceDriverFactory {
    fn new(drivers: Vec<Arc<StubResumeDriver>>) -> Self {
        Self {
            drivers: Mutex::new(VecDeque::from(drivers)),
            spawn_count: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl AgentDriverFactory for SequenceDriverFactory {
    async fn spawn(&self, _cfg: &AcpSpawnConfig) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        self.spawn_count.fetch_add(1, Ordering::SeqCst);
        let driver =
            self.drivers.lock().unwrap().pop_front().ok_or_else(|| {
                AgentDriverError::SpawnFailed("no scripted driver remaining".into())
            })?;
        Ok(driver as Arc<dyn AgentDriver>)
    }
}

fn build_engine_with_timeout(
    temp_dir: &Path,
    factory: Arc<SequenceDriverFactory>,
    rpc_timeout: Duration,
) -> Arc<InProcessEngine> {
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let provider = RegisteredAgentProvider {
        id: "resume-stub".into(),
        plugin_id: "agent.resume-stub".into(),
        display_name: "ResumeStub".into(),
        kind: "acp".into(),
        available: true,
        executable: Some("/bin/resume-stub".into()),
        args: Vec::new(),
        auth_method: None,
        install_hint: None,
        driver_factory: factory,
        subagent_observer: Arc::new(NoopSubagentObserver::new()),
        quota_provider: None,
    };
    let mut deps = EngineDependencies::for_storage(storage, temp_dir.to_path_buf(), None);
    deps.set_isolated_workspace_bases(temp_dir.join("worktrees"), temp_dir.join("shadow"));
    deps.providers = vec![provider];
    deps.session_rpc_timeout = Some(rpc_timeout);
    Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"))
}

#[tokio::test]
async fn send_turn_recovers_from_hanging_resume_via_timeout_and_new_session() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut d1 = StubResumeDriver::new("unused-1");
    d1.hang_resume = true;
    let driver1 = Arc::new(d1);
    let driver2 = Arc::new(StubResumeDriver::new("fresh-sess-2"));
    let factory = Arc::new(SequenceDriverFactory::new(vec![
        Arc::clone(&driver1),
        Arc::clone(&driver2),
    ]));
    let engine = build_engine_with_timeout(
        temp.path(),
        Arc::clone(&factory),
        Duration::from_millis(150),
    );

    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    engine
        .runtime
        .storage
        .update_thread_acp_session_id(&tid, Some("stale-sid-1"))
        .expect("seed acp_session_id");
    let mut rx = engine.subscribe_tui_events();

    timeout(
        Duration::from_secs(2),
        engine.send_turn_for_thread(&main.thread_id, "hello after hang"),
    )
    .await
    .expect("send_turn must time out hanging resume and recover")
    .expect("send_turn ok");

    assert_eq!(driver1.resume_called.load(Ordering::SeqCst), 1);
    assert!(driver1.shutdown_called.load(Ordering::SeqCst));
    assert!(!driver1.is_running());
    assert_eq!(factory.spawn_count.load(Ordering::SeqCst), 2);
    assert_eq!(driver2.new_session_called.load(Ordering::SeqCst), 1);
    assert_eq!(driver2.submit_called.load(Ordering::SeqCst), 1);

    let stored_sid = engine
        .runtime
        .storage
        .get_thread(&tid)
        .unwrap()
        .unwrap()
        .acp_session_id;
    assert_eq!(stored_sid.as_deref(), Some("fresh-sess-2"));

    timeout(Duration::from_secs(1), async {
        loop {
            if matches!(
                rx.recv().await,
                Some(TuiEngineEvent::TurnCompleted { thread_id, .. }) if thread_id == main.thread_id
            ) {
                break;
            }
        }
    })
    .await
    .expect("turn completed event");

    engine.shutdown().await;
}

#[tokio::test]
async fn agent_options_recovers_from_hanging_resume_and_releases_turn_guard() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut d1 = StubResumeDriver::new("unused-1");
    d1.hang_resume = true;
    let driver1 = Arc::new(d1);
    let driver2 = Arc::new(StubResumeDriver::new("fresh-opts-2"));
    let factory = Arc::new(SequenceDriverFactory::new(vec![
        Arc::clone(&driver1),
        Arc::clone(&driver2),
    ]));
    let engine = build_engine_with_timeout(
        temp.path(),
        Arc::clone(&factory),
        Duration::from_millis(150),
    );

    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    engine
        .runtime
        .storage
        .update_thread_acp_session_id(&tid, Some("stale-opts-1"))
        .expect("seed acp_session_id");

    let snap = timeout(
        Duration::from_secs(2),
        engine.agent_options(&main.thread_id),
    )
    .await
    .expect("agent_options must finish within timeout")
    .expect("agent_options ok");
    assert_eq!(snap.thread_id, main.thread_id);
    assert!(driver1.shutdown_called.load(Ordering::SeqCst));
    assert_eq!(driver2.new_session_called.load(Ordering::SeqCst), 1);

    let guard = engine
        .runtime
        .thread_locks
        .try_acquire(&main.thread_id)
        .expect("try_acquire");
    assert!(guard.is_some(), "agent_options must release _turn_guard");
    drop(guard);

    timeout(
        Duration::from_secs(2),
        engine.send_turn_for_thread(&main.thread_id, "followup"),
    )
    .await
    .expect("followup send_turn must succeed immediately")
    .expect("send_turn ok");
    assert_eq!(driver2.submit_called.load(Ordering::SeqCst), 1);

    engine.shutdown().await;
}

#[tokio::test]
async fn agent_options_falls_back_on_session_init_error_and_releases_turn_guard() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut d1 = StubResumeDriver::new("unused-1");
    d1.hang_resume = true;
    let driver1 = Arc::new(d1);
    let mut d2 = StubResumeDriver::new("unused-2");
    d2.hang_new_session = true;
    let driver2 = Arc::new(d2);
    let driver3 = Arc::new(StubResumeDriver::new("fresh-turn-3"));
    let factory = Arc::new(SequenceDriverFactory::new(vec![
        Arc::clone(&driver1),
        Arc::clone(&driver2),
        Arc::clone(&driver3),
    ]));
    let engine = build_engine_with_timeout(
        temp.path(),
        Arc::clone(&factory),
        Duration::from_millis(120),
    );

    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    engine
        .runtime
        .storage
        .update_thread_acp_session_id(&tid, Some("stale-fail-1"))
        .expect("seed acp_session_id");

    let err = timeout(
        Duration::from_secs(2),
        engine.agent_options(&main.thread_id),
    )
    .await
    .expect("agent_options must time out promptly rather than hang")
    .expect_err("agent_options must propagate error when new_session fallback times out");
    assert!(matches!(err, EngineError::Transport(_)), "got {err:?}");
    assert!(driver1.shutdown_called.load(Ordering::SeqCst));
    assert!(driver2.shutdown_called.load(Ordering::SeqCst));

    timeout(
        Duration::from_secs(2),
        engine.send_turn_for_thread(&main.thread_id, "recover on third driver"),
    )
    .await
    .expect("subsequent send_turn must not be blocked")
    .expect("send_turn ok");
    assert_eq!(driver3.resume_called.load(Ordering::SeqCst), 0);
    assert_eq!(driver3.submit_called.load(Ordering::SeqCst), 1);

    engine.shutdown().await;
}

#[tokio::test]
async fn remapped_resume_session_id_calls_alias_session_and_updates_sqlite() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut d1 = StubResumeDriver::new("unused-1");
    d1.resume_session_id_override = Some("remapped-sid-99".to_string());
    let driver1 = Arc::new(d1);
    let factory = Arc::new(SequenceDriverFactory::new(vec![Arc::clone(&driver1)]));
    let engine = build_engine_with_timeout(temp.path(), factory, Duration::from_millis(150));

    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    engine
        .runtime
        .storage
        .update_thread_acp_session_id(&tid, Some("prev-sid-1"))
        .expect("seed acp_session_id");

    timeout(
        Duration::from_secs(2),
        engine.send_turn_for_thread(&main.thread_id, "remapped"),
    )
    .await
    .expect("remapped turn")
    .expect("send_turn ok");

    assert_eq!(
        driver1.aliases.lock().unwrap().as_slice(),
        &[("prev-sid-1".to_string(), "remapped-sid-99".to_string())]
    );
    assert_eq!(driver1.new_session_called.load(Ordering::SeqCst), 0);
    assert_eq!(driver1.submit_called.load(Ordering::SeqCst), 1);

    let stored_sid = engine
        .runtime
        .storage
        .get_thread(&tid)
        .unwrap()
        .unwrap()
        .acp_session_id;
    assert_eq!(stored_sid.as_deref(), Some("remapped-sid-99"));

    engine.shutdown().await;
}

#[tokio::test]
async fn activate_session_config_setter_timeout_force_invalidates_driver() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut d1 = StubResumeDriver::new("cfg-sess-1");
    d1.hang_set_config = true;
    let driver1 = Arc::new(d1);
    let factory = Arc::new(SequenceDriverFactory::new(vec![Arc::clone(&driver1)]));
    let engine = build_engine_with_timeout(temp.path(), factory, Duration::from_millis(120));

    {
        let mut state = engine.runtime.lock().unwrap();
        state
            .default_config
            .entry("resume-stub".to_string())
            .or_default()
            .insert("model".to_string(), "target-model".to_string());
    }

    let main = engine.ensure_main_thread().await.expect("main");
    let err = timeout(
        Duration::from_secs(2),
        engine.send_turn_for_thread(&main.thread_id, "config timeout"),
    )
    .await
    .expect("config timeout must bound send_turn")
    .expect_err("config timeout must fail turn");
    assert!(matches!(err, EngineError::Transport(_)), "got {err:?}");
    assert!(driver1.shutdown_called.load(Ordering::SeqCst));
    assert!(!driver1.is_running());
    assert!(!engine
        .runtime
        .lock()
        .unwrap()
        .active_acp_sessions
        .contains_key(&main.thread_id));

    engine.shutdown().await;
}

#[tokio::test]
async fn attach_resumed_acp_session_timeout_force_invalidates_driver() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut d1 = StubResumeDriver::new("unused-1");
    d1.supports_load = true;
    d1.hang_load = true;
    let driver1 = Arc::new(d1);
    let factory = Arc::new(SequenceDriverFactory::new(vec![Arc::clone(&driver1)]));
    let engine = build_engine_with_timeout(temp.path(), factory, Duration::from_millis(120));

    let main = engine.ensure_main_thread().await.expect("main");
    let err = timeout(
        Duration::from_secs(2),
        engine.resume_agent_session(&main.thread_id, "ext-sid-1", None, None),
    )
    .await
    .expect("load_session timeout must bound resume_agent_session")
    .expect_err("load_session timeout must return Transport error");
    assert!(matches!(err, EngineError::Transport(_)), "got {err:?}");
    assert!(driver1.shutdown_called.load(Ordering::SeqCst));
    assert!(!driver1.is_running());

    engine.shutdown().await;
}

#[tokio::test]
async fn dead_driver_eviction_and_invalidation_prune_permissions_and_reconcile_subagents() {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver1 = Arc::new(StubResumeDriver::new("sess-dead-1"));
    let driver2 = Arc::new(StubResumeDriver::new("sess-live-2"));
    let driver3 = Arc::new(StubResumeDriver::new("sess-live-3"));
    let factory = Arc::new(SequenceDriverFactory::new(vec![
        Arc::clone(&driver1),
        Arc::clone(&driver2),
        Arc::clone(&driver3),
    ]));
    let engine = build_engine_with_timeout(temp.path(), factory, Duration::from_millis(150));
    let main = engine.ensure_main_thread().await.expect("main");

    engine
        .send_turn_for_thread(&main.thread_id, "boot")
        .await
        .expect("boot turn");
    let (sid1, scope_key) = {
        let state = engine.runtime.lock().unwrap();
        let entry = state.active_acp_sessions.get(&main.thread_id).unwrap();
        (entry.session_id.clone(), entry.driver_scope_key.clone())
    };
    {
        let mut state = engine.runtime.lock().unwrap();
        state.pending_permissions.insert(
            "perm-dead".into(),
            PendingPermissionRecord {
                driver: Arc::clone(&driver1) as Arc<dyn AgentDriver>,
                json_rpc_id: serde_json::json!(1),
                options: vec![AcpPermissionOption {
                    option_id: "allow".into(),
                    name: "Allow".into(),
                    kind: "allow_once".into(),
                }],
                session_id: sid1,
                thread_id: main.thread_id.clone(),
                request: ToolInvocationRequest::new("bash", serde_json::json!({})),
                policy_gate: None,
            },
        );
        state.pending_permissions.insert(
            "perm-other".into(),
            PendingPermissionRecord {
                driver: Arc::clone(&driver2) as Arc<dyn AgentDriver>,
                json_rpc_id: serde_json::json!(2),
                options: Vec::new(),
                session_id: "other-sess".into(),
                thread_id: "other-thread".into(),
                request: ToolInvocationRequest::new("read", serde_json::json!({})),
                policy_gate: None,
            },
        );
    }
    engine.runtime.record_layer1_subagent(
        &main.thread_id,
        SubagentSnapshot {
            id: "sa-dead-drv".into(),
            role: "Worker".into(),
            agent_type: "research".into(),
            model: None,
            activity: Some("running".into()),
            status: SubagentStatus::Running,
            started_at_ms: 1000,
            completed_at_ms: None,
        },
    );

    // Simulate dead driver1; agent_options calls current_driver_if_running and must evict + prune + reconcile.
    driver1.running.store(false, Ordering::SeqCst);
    engine
        .agent_options(&main.thread_id)
        .await
        .expect("agent_options recovers");
    assert_eq!(
        engine
            .runtime
            .layer1_subagent_status(&main.thread_id, "sa-dead-drv"),
        Some(SubagentStatus::Failed)
    );
    {
        let state = engine.runtime.lock().unwrap();
        assert!(!state.pending_permissions.contains_key("perm-dead"));
        assert!(state.pending_permissions.contains_key("perm-other"));
    }

    // Force-invalidation must also prune pending_permissions for the invalidated session.
    let (sid2, gen2) = {
        let state = engine.runtime.lock().unwrap();
        let entry = state.active_acp_sessions.get(&main.thread_id).unwrap();
        (entry.session_id.clone(), entry.driver_gen)
    };
    engine.runtime.lock().unwrap().pending_permissions.insert(
        "perm-inv".into(),
        PendingPermissionRecord {
            driver: Arc::clone(&driver2) as Arc<dyn AgentDriver>,
            json_rpc_id: serde_json::json!(3),
            options: Vec::new(),
            session_id: sid2,
            thread_id: main.thread_id.clone(),
            request: ToolInvocationRequest::new("write", serde_json::json!({})),
            policy_gate: None,
        },
    );
    let provider = engine
        .runtime
        .driver_registry
        .get("resume-stub")
        .expect("provider");
    let evicted = provider
        .force_invalidate_driver(
            &scope_key,
            &(Arc::clone(&driver2) as Arc<dyn AgentDriver>),
            gen2,
            &engine.runtime.state,
        )
        .await;
    assert_eq!(evicted, vec![main.thread_id.clone()]);
    {
        let state = engine.runtime.lock().unwrap();
        assert!(!state.active_acp_sessions.contains_key(&main.thread_id));
        assert!(!state.pending_permissions.contains_key("perm-inv"));
        assert!(state.pending_permissions.contains_key("perm-other"));
    }

    // Also verify reconcile_stale_scope_sessions evicts wrong-gen sibling session + permissions + reconciles subagents.
    let sibling = engine
        .create_root_thread(Some("Sibling"))
        .await
        .expect("sibling");
    let _ = engine
        .send_turn_for_thread(&sibling.thread_id, "boot")
        .await
        .expect("boot sibling");
    let sib_sid = {
        let state = engine.runtime.lock().unwrap();
        state
            .active_acp_sessions
            .get(&sibling.thread_id)
            .unwrap()
            .session_id
            .clone()
    };
    engine.runtime.record_layer1_subagent(
        &sibling.thread_id,
        grein_core::port::dto::SubagentSnapshot {
            id: "sa-sib-stale".into(),
            role: "Sibling".into(),
            agent_type: "research".into(),
            model: None,
            activity: Some("running".into()),
            status: SubagentStatus::Running,
            started_at_ms: 1000,
            completed_at_ms: None,
        },
    );
    engine.runtime.lock().unwrap().pending_permissions.insert(
        "perm-sib-stale".into(),
        PendingPermissionRecord {
            driver: Arc::clone(&driver2) as Arc<dyn AgentDriver>,
            json_rpc_id: serde_json::json!(4),
            options: Vec::new(),
            session_id: sib_sid,
            thread_id: sibling.thread_id.clone(),
            request: ToolInvocationRequest::new("write", serde_json::json!({})),
            policy_gate: None,
        },
    );
    engine.runtime.reconcile_stale_scope_sessions(
        "resume-stub",
        &scope_key,
        gen2 + 99,
        &main.thread_id,
    );
    assert_eq!(
        engine
            .runtime
            .layer1_subagent_status(&sibling.thread_id, "sa-sib-stale"),
        Some(SubagentStatus::Failed)
    );
    {
        let state = engine.runtime.lock().unwrap();
        assert!(!state.active_acp_sessions.contains_key(&sibling.thread_id));
        assert!(!state.pending_permissions.contains_key("perm-sib-stale"));
        assert!(state.pending_permissions.contains_key("perm-other"));
    }

    engine.shutdown().await;
}
