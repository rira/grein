use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpMcpServer, AcpSessionCapabilities, AcpSessionInfo, AcpSpawnConfig,
    AgentDriver, AgentDriverError, AgentDriverFactory, DriverEvent,
};
use grein_core::model::{ThreadId, ThreadStatus};
use grein_core::port::dto::{SubagentStatus, TuiEngineEvent};
use grein_core::storage::sqlite::SqliteStorage;
use serde_json::json;
use tokio::sync::{mpsc, Notify};
use tokio::time::timeout;

use super::super::ports::{AgentSessionPort, AgentTurnPort, ThreadUseCasePort};
use super::super::types::{parse_typed_id, RegisteredAgentProvider};
use super::{EngineDependencies, InProcessEngine};
use crate::subagent_watch::NoopSubagentObserver;

async fn wait_for_turn_completed(
    rx: &mut mpsc::Receiver<TuiEngineEvent>,
    target_thread_id: &str,
    context: &str,
) {
    timeout(Duration::from_secs(1), async {
        loop {
            if matches!(
                rx.recv().await,
                Some(TuiEngineEvent::TurnCompleted { thread_id, .. }) if thread_id == target_thread_id
            ) {
                break;
            }
        }
    })
    .await
    .expect(context);
}

struct HangHardeningDriver {
    running: AtomicBool,
    subscribers: Mutex<HashMap<String, Vec<mpsc::UnboundedSender<DriverEvent>>>>,
    early_events: Mutex<HashMap<String, Vec<DriverEvent>>>,
    init_entered: Option<Arc<Notify>>,
    init_block: Option<Arc<Notify>>,
    prompt_entered: Arc<Notify>,
    hung_prompt: bool,
    emit_subagent_on_hang: bool,
    load_returns_remapped: Option<String>,
    supports_load_session: bool,
}

impl HangHardeningDriver {
    fn new() -> Self {
        Self {
            running: AtomicBool::new(true),
            subscribers: Mutex::new(HashMap::new()),
            early_events: Mutex::new(HashMap::new()),
            init_entered: None,
            init_block: None,
            prompt_entered: Arc::new(Notify::new()),
            hung_prompt: false,
            emit_subagent_on_hang: false,
            load_returns_remapped: None,
            supports_load_session: false,
        }
    }

    fn emit(&self, session_id: &str, ev: DriverEvent) {
        let subs = self.subscribers.lock().unwrap();
        if let Some(list) = subs.get(session_id) {
            if !list.is_empty() {
                for tx in list {
                    let _ = tx.send(ev.clone());
                }
                return;
            }
        }
        drop(subs);
        self.early_events
            .lock()
            .unwrap()
            .entry(session_id.to_string())
            .or_default()
            .push(ev);
    }
}

#[async_trait]
impl AgentDriver for HangHardeningDriver {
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
            agent_name: Some("hang-stub".into()),
            agent_version: Some("1.0".into()),
            supports_system_prompt_append: true,
            supports_image_prompts: false,
            load_session: self.supports_load_session,
            session_capabilities: AcpSessionCapabilities {
                load: self.supports_load_session,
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
        Ok(AcpSessionInfo {
            session_id: "hang-sess-1".into(),
            ..AcpSessionInfo::default()
        })
    }

    async fn load_session(
        &self,
        session_id: &str,
        _cwd: &Path,
        _mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        let resolved = self
            .load_returns_remapped
            .clone()
            .unwrap_or_else(|| session_id.to_string());
        self.emit(
            session_id,
            DriverEvent::UserMessageChunk {
                session_id: session_id.to_string(),
                text: "replayed user".into(),
            },
        );
        self.emit(
            &resolved,
            DriverEvent::StreamChunk {
                session_id: resolved.clone(),
                text: "replayed assistant".into(),
                parent_tool_use_id: None,
            },
        );
        Ok(AcpSessionInfo {
            session_id: resolved,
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
        if let Some(buffered) = self.early_events.lock().unwrap().remove(session_id) {
            for ev in buffered {
                let _ = tx.send(ev);
            }
        }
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
        if self.hung_prompt && prompt.contains("hang") {
            if self.emit_subagent_on_hang {
                self.emit(
                    session_id,
                    DriverEvent::ToolCall {
                        session_id: session_id.to_string(),
                        tool_call_id: "sa-hung-1".into(),
                        name: "Task".into(),
                        title: "HungSubagent".into(),
                        args: json!({"description": "HungSubagent", "subagent_type": "research"}),
                        status: "pending".into(),
                        kind: None,
                        claude_tool_name: Some("Agent".into()),
                        raw_input: None,
                        parent_tool_use_id: None,
                    },
                );
            }
            std::future::pending::<()>().await;
            unreachable!();
        }
        if prompt.contains("remap-dual") {
            self.emit(
                "remap-sess-2",
                DriverEvent::StreamChunk {
                    session_id: "remap-sess-2".into(),
                    text: "from-remap".into(),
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

struct ScopeRoutingFactory {
    slow_scope_driver: Arc<HangHardeningDriver>,
    fast_scope_driver: Arc<HangHardeningDriver>,
    spawn_counts: Mutex<HashMap<String, usize>>,
}

#[async_trait]
impl AgentDriverFactory for ScopeRoutingFactory {
    async fn spawn(&self, cfg: &AcpSpawnConfig) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        let key = cfg
            .cwd
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        *self
            .spawn_counts
            .lock()
            .unwrap()
            .entry(key.clone())
            .or_insert(0) += 1;
        if key.contains("slow") {
            Ok(Arc::clone(&self.slow_scope_driver) as Arc<dyn AgentDriver>)
        } else {
            Ok(Arc::clone(&self.fast_scope_driver) as Arc<dyn AgentDriver>)
        }
    }
}

struct SingleDriverFactory {
    driver: Arc<HangHardeningDriver>,
}

#[async_trait]
impl AgentDriverFactory for SingleDriverFactory {
    async fn spawn(&self, _cfg: &AcpSpawnConfig) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.driver) as Arc<dyn AgentDriver>)
    }
}

fn build_engine(temp_dir: &Path, driver: Arc<HangHardeningDriver>) -> Arc<InProcessEngine> {
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let provider = RegisteredAgentProvider {
        id: "hang-stub".into(),
        plugin_id: "agent.hang-stub".into(),
        display_name: "HangStub".into(),
        kind: "acp".into(),
        available: true,
        executable: Some("/bin/hang-stub".into()),
        args: Vec::new(),
        auth_method: None,
        install_hint: None,
        driver_factory: Arc::new(SingleDriverFactory { driver }),
        subagent_observer: Arc::new(NoopSubagentObserver::new()),
        quota_provider: None,
    };
    let mut deps = EngineDependencies::for_storage(storage, temp_dir.to_path_buf(), None);
    deps.providers = vec![provider];
    Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"))
}

#[tokio::test]
async fn cancel_turn_aborts_hung_acp_and_releases_turn_lock_for_followup_ops() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut d = HangHardeningDriver::new();
    d.hung_prompt = true;
    d.emit_subagent_on_hang = true;
    let driver = Arc::new(d);
    let engine = build_engine(temp.path(), Arc::clone(&driver));
    engine.set_test_cancel_grace_timeout(Duration::from_millis(80));
    let main = engine.ensure_main_thread().await.expect("main");
    let side = engine
        .create_root_thread(Some("Disposable"))
        .await
        .expect("side");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let mut rx = engine.subscribe_tui_events();
    let eng_turn = Arc::clone(&engine);
    let main_id = main.thread_id.clone();
    let hung_turn =
        tokio::spawn(async move { eng_turn.send_turn_for_thread(&main_id, "hang").await });
    timeout(Duration::from_secs(2), driver.prompt_entered.notified())
        .await
        .expect("prompt entered");

    // Wait until subagent is recorded Running before cancelling.
    timeout(Duration::from_secs(2), async {
        loop {
            if engine
                .runtime
                .layer1_subagent_status(&main.thread_id, "sa-hung-1")
                == Some(SubagentStatus::Running)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("subagent running");

    timeout(Duration::from_secs(2), engine.cancel_turn(&main.thread_id))
        .await
        .expect("cancel_turn must bound hung ACP grace wait")
        .expect("cancel_turn ok");

    let hung_res = timeout(Duration::from_secs(1), hung_turn)
        .await
        .expect("hung send_turn must unwind immediately after grace abort")
        .expect("join");
    assert!(hung_res.is_ok(), "cancelled turn unwind ok: {hung_res:?}");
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
        engine
            .runtime
            .layer1_subagent_status(&main.thread_id, "sa-hung-1"),
        Some(SubagentStatus::Failed)
    );

    // Late ToolCallUpdate from dying/hung ACP must not resurrect cancelled subagent to Running.
    driver.emit(
        "hang-sess-1",
        DriverEvent::ToolCallUpdate {
            session_id: "hang-sess-1".into(),
            tool_call_id: "sa-hung-1".into(),
            name: "Task".into(),
            title: None,
            status: "in_progress".into(),
            output: "".into(),
            kind: None,
            claude_tool_name: Some("Agent".into()),
            raw_input: Some(json!({"description": "HungSubagent", "subagent_type": "Explore"})),
            parent_tool_use_id: None,
        },
    );
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(
        engine
            .runtime
            .layer1_subagent_status(&main.thread_id, "sa-hung-1"),
        Some(SubagentStatus::Failed),
        "late update must not resurrect cancelled subagent"
    );

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentUpdated { subagent, .. }
            if subagent.id == "sa-hung-1" && subagent.status == SubagentStatus::Failed
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::TurnCancelled { thread_id, .. } if thread_id == &main.thread_id
    )));

    // Subsequent send_turn, reset_thread_session, and delete_thread must not deadlock on _turn_guard.
    timeout(
        Duration::from_secs(2),
        engine.send_turn_for_thread(&main.thread_id, "follow-up"),
    )
    .await
    .expect("follow-up send_turn must not deadlock")
    .expect("follow-up ok");

    assert_eq!(
        engine
            .runtime
            .layer1_subagent_status(&main.thread_id, "sa-hung-1"),
        None
    );

    timeout(
        Duration::from_secs(2),
        engine.reset_thread_session(&main.thread_id),
    )
    .await
    .expect("reset_thread_session must not deadlock")
    .expect("reset ok");

    timeout(
        Duration::from_secs(2),
        engine.delete_thread(&side.thread_id),
    )
    .await
    .expect("delete_thread must not deadlock")
    .expect("delete ok");

    engine.shutdown().await;
}

#[tokio::test]
async fn load_session_remapped_session_id_routes_both_requested_and_remapped_events() {
    let temp = tempfile::tempdir().expect("tempdir");
    let mut d = HangHardeningDriver::new();
    d.supports_load_session = true;
    d.load_returns_remapped = Some("remap-sess-2".to_string());
    let driver = Arc::new(d);

    let engine = build_engine(temp.path(), Arc::clone(&driver));
    engine.set_test_quiet_timeout(Duration::from_millis(40));
    let main = engine.ensure_main_thread().await.expect("main");
    let mut rx = engine.subscribe_tui_events();

    let summary = engine
        .resume_agent_session(&main.thread_id, "req-sess-1", None, None)
        .await
        .expect("resume_agent_session");
    assert_eq!(summary.thread_id, main.thread_id);

    let transcript_after_load = engine
        .get_thread_transcript(&main.thread_id)
        .await
        .expect("transcript");
    assert!(
        transcript_after_load.iter().any(|t| t.content == "replayed user")
            && transcript_after_load
                .iter()
                .any(|t| t.content == "replayed assistant"),
        "events emitted on both requested and remapped IDs during load_session must be captured: {transcript_after_load:?}"
    );

    timeout(
        Duration::from_secs(2),
        engine.send_turn_for_thread(&main.thread_id, "remap-dual"),
    )
    .await
    .expect("turn on remapped session must not detach or time out")
    .expect("turn ok");

    let transcript_after_turn = engine
        .get_thread_transcript(&main.thread_id)
        .await
        .expect("transcript");
    assert_eq!(
        transcript_after_turn.last().map(|t| t.content.as_str()),
        Some("from-remap")
    );
    while rx.try_recv().is_ok() {}
    driver.emit(
        "req-sess-1",
        DriverEvent::StreamChunk {
            session_id: "req-sess-1".into(),
            text: "from-req".into(),
            parent_tool_use_id: None,
        },
    );
    wait_for_turn_completed(
        &mut rx,
        &main.thread_id,
        "event on requested session_id must still route to thread",
    )
    .await;
    let transcript_after_req = engine
        .get_thread_transcript(&main.thread_id)
        .await
        .expect("transcript");
    assert_eq!(
        transcript_after_req.last().map(|t| t.content.as_str()),
        Some("from-req")
    );

    engine.shutdown().await;
}

#[tokio::test]
async fn ensure_driver_with_caps_does_not_starve_other_scopes_when_one_scope_hangs() {
    let slow_entered = Arc::new(Notify::new());
    let slow_block = Arc::new(Notify::new());
    let mut slow_d = HangHardeningDriver::new();
    slow_d.init_entered = Some(Arc::clone(&slow_entered));
    slow_d.init_block = Some(Arc::clone(&slow_block));
    let slow_driver = Arc::new(slow_d);
    let fast_driver = Arc::new(HangHardeningDriver::new());

    let factory = Arc::new(ScopeRoutingFactory {
        slow_scope_driver: Arc::clone(&slow_driver),
        fast_scope_driver: Arc::clone(&fast_driver),
        spawn_counts: Mutex::new(HashMap::new()),
    });
    let runtime = Arc::new(super::providers::AcpProviderRuntime::from_registered(
        RegisteredAgentProvider {
            id: "stub".into(),
            plugin_id: "agent.stub".into(),
            display_name: "Stub".into(),
            kind: "acp".into(),
            available: true,
            executable: Some("/bin/stub".into()),
            args: Vec::new(),
            auth_method: None,
            install_hint: None,
            driver_factory: Arc::clone(&factory) as Arc<dyn AgentDriverFactory>,
            subagent_observer: Arc::new(NoopSubagentObserver::new()),
            quota_provider: None,
        },
    ));
    let seq = std::sync::atomic::AtomicU64::new(1);

    let slow_rt = Arc::clone(&runtime);
    let slow_cfg = AcpSpawnConfig::new("/bin/stub", Vec::<String>::new()).with_cwd("/tmp/slow");
    let slow_task = tokio::spawn(async move {
        let s = std::sync::atomic::AtomicU64::new(100);
        slow_rt
            .ensure_driver_with_caps("scope-slow", &slow_cfg, &s)
            .await
    });

    timeout(Duration::from_secs(2), slow_entered.notified())
        .await
        .expect("slow scope entered initialize");

    let fast_cfg = AcpSpawnConfig::new("/bin/stub", Vec::<String>::new()).with_cwd("/tmp/fast");
    let (_, gen1, _) = timeout(
        Duration::from_millis(250),
        runtime.ensure_driver_with_caps("scope-fast", &fast_cfg, &seq),
    )
    .await
    .expect("fast scope must not be starved by slow scope handshake")
    .expect("fast scope ok");

    // Concurrent/second call for same fast scope reuses singleflight driver.
    let (_, gen2, _) = timeout(
        Duration::from_millis(250),
        runtime.ensure_driver_with_caps("scope-fast", &fast_cfg, &seq),
    )
    .await
    .expect("fast scope reuse must not block")
    .expect("fast scope reuse ok");
    assert_eq!(gen1, gen2);
    assert_eq!(
        factory
            .spawn_counts
            .lock()
            .unwrap()
            .get("/tmp/fast")
            .copied(),
        Some(1)
    );

    timeout(
        Duration::from_millis(250),
        runtime.cancel_session("scope-fast", "s1", gen1),
    )
    .await
    .expect("cancel_session must not be starved by slow scope handshake")
    .expect("cancel_session ok");

    slow_block.notify_waiters();
    slow_task.await.unwrap().expect("slow task ok");
    runtime.shutdown_driver().await;
}
