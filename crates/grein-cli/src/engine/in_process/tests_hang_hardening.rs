use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpMcpServer, AcpPermissionOption, AcpSessionCapabilities, AcpSessionInfo,
    AcpSpawnConfig, AgentDriver, AgentDriverError, AgentDriverFactory, DriverEvent,
    StdioAgentDriverFactory,
};
use grein_core::model::{NodeId, ThreadId, ThreadStatus};
use grein_core::port::dto::{SubagentStatus, TuiEngineEvent};
use grein_core::storage::sqlite::SqliteStorage;
use grein_tui::engine_port::TuiEnginePort;
use serde_json::json;
use tokio::sync::{mpsc, Notify};
use tokio::time::timeout;

use super::super::ports::{AgentSessionPort, AgentTurnPort, ThreadUseCasePort};
use super::super::types::{parse_typed_id, PermissionDecisionPayload, RegisteredAgentProvider};
use super::listener::spawn_session_listener;
use super::{EngineDependencies, InProcessEngine};
use crate::bootstrap::adapter::{EngineClientPort, InitialSessionMode};
use crate::subagent_watch::{NoopSubagentObserver, SubagentObserverPort, SubagentWatcher};

fn tool_call_ev(
    session_id: &str,
    tool_call_id: &str,
    name: &str,
    title: &str,
    args: serde_json::Value,
) -> DriverEvent {
    DriverEvent::ToolCall {
        session_id: session_id.into(),
        tool_call_id: tool_call_id.into(),
        name: name.into(),
        title: title.into(),
        args,
        status: "pending".into(),
        kind: None,
        claude_tool_name: None,
        raw_input: None,
        parent_tool_use_id: None,
    }
}

fn tool_update_ev(
    session_id: &str,
    tool_call_id: &str,
    name: &str,
    status: &str,
    output: &str,
) -> DriverEvent {
    DriverEvent::ToolCallUpdate {
        session_id: session_id.into(),
        tool_call_id: tool_call_id.into(),
        name: name.into(),
        title: None,
        status: status.into(),
        output: output.into(),
        kind: None,
        claude_tool_name: None,
        raw_input: None,
        parent_tool_use_id: None,
    }
}

async fn wait_for_turn_completed(
    rx: &mut mpsc::UnboundedReceiver<TuiEngineEvent>,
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

async fn dummy_driver() -> Arc<dyn AgentDriver> {
    let factory = StdioAgentDriverFactory::new();
    let cfg = AcpSpawnConfig::new("sh", ["-c", "cat"]);
    factory.spawn(&cfg).await.expect("spawn cat")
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
                text: "replayed assistant".into(), parent_tool_use_id: None,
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
                    text: "from-remap".into(), parent_tool_use_id: None,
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
                text: format!("ok:{prompt}"), parent_tool_use_id: None,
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
        *self.spawn_counts.lock().unwrap().entry(key.clone()).or_insert(0) += 1;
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
    let side = engine.create_root_thread(Some("Disposable")).await.expect("side");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let mut rx = engine.subscribe_tui_events();
    let eng_turn = Arc::clone(&engine);
    let main_id = main.thread_id.clone();
    let hung_turn = tokio::spawn(async move { eng_turn.send_turn_for_thread(&main_id, "hang").await });
    timeout(Duration::from_secs(2), driver.prompt_entered.notified()).await.expect("prompt entered");

    // Wait until subagent is recorded Running before cancelling.
    timeout(Duration::from_secs(2), async {
        loop {
            if engine.runtime.layer1_subagent_status(&main.thread_id, "sa-hung-1")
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
        engine.runtime.storage.get_thread(&tid).unwrap().unwrap().status,
        ThreadStatus::Idle
    );
    assert_eq!(
        engine
            .runtime
            .layer1_subagent_status(&main.thread_id, "sa-hung-1"),
        None,
        "wedged session invalidation must prune cancelled terminal subagent"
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
        None,
        "late update must not resurrect pruned cancelled subagent"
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
        TuiEngineEvent::SubagentRemoved { thread_id, subagent_id }
            if thread_id == &main.thread_id && subagent_id == "sa-hung-1"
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

    timeout(Duration::from_secs(2), engine.delete_thread(&side.thread_id))
        .await
        .expect("delete_thread must not deadlock")
        .expect("delete ok");

    engine.shutdown().await;
}

#[tokio::test]
async fn unsolicited_suppresses_premature_quiet_and_usage_while_tools_or_subagents_active() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let brain = temp.path().join("brain");
    let child_log = brain.join("sa-live/.system_generated/logs/transcript.jsonl");
    std::fs::create_dir_all(child_log.parent().unwrap()).unwrap();
    std::fs::write(
        &child_log,
        format!("{}\n", json!({"step_index": 1, "thinking": "still working"})),
    )
    .unwrap();

    let watcher =
        SubagentWatcher::with_timings_unattached(brain, Duration::from_secs(60), Duration::from_millis(20));
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.subagent_observer = Arc::clone(&watcher) as Arc<dyn SubagentObserverPort>;
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    watcher.attach_emitter(engine.runtime.event_bus.emitter_callback());
    engine.set_test_quiet_timeout(Duration::from_millis(40));

    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;
    let mut rx = engine.subscribe_tui_events();

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (_cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-active-unsol".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    // 1. Unsolicited text + active parent tool -> quiet timeout and UsageUpdate must not finalize prematurely.
    ev_tx
        .send(DriverEvent::StreamChunk {
            session_id: "s-active-unsol".into(),
            text: "Running tool...".into(), parent_tool_use_id: None,
        })
        .unwrap();
    ev_tx
        .send(tool_call_ev(
            "s-active-unsol",
            "tc-unsol-1",
            "bash",
            "Run tests",
            json!({"command": "cargo test"}),
        ))
        .unwrap();

    tokio::time::sleep(Duration::from_millis(90)).await;
    ev_tx
        .send(DriverEvent::UsageUpdate {
            session_id: "s-active-unsol".into(),
            used: 100,
            size: 1000,
            parent_tool_use_id: None,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;

    let mut early_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        early_events.push(ev);
    }
    assert!(
        !early_events.iter().any(|e| matches!(
            e,
            TuiEngineEvent::TurnCompleted { thread_id, .. } if thread_id == &main.thread_id
        )),
        "active tool must suppress premature quiet_timeout and UsageUpdate finalization: {early_events:?}"
    );

    // Finish the tool -> quiet timeout fires and finalizes cleanly.
    ev_tx
        .send(tool_update_ev(
            "s-active-unsol",
            "tc-unsol-1",
            "bash",
            "completed",
            "ok",
        ))
        .unwrap();

    wait_for_turn_completed(
        &mut rx,
        &main.thread_id,
        "TurnCompleted after active tool finishes",
    )
    .await;

    // 2. Unsolicited wakeup launches invoke_subagent that is confirmed running -> suppress premature finalization.
    ev_tx
        .send(DriverEvent::StreamChunk {
            session_id: "s-active-unsol".into(),
            text: "Delegating...".into(), parent_tool_use_id: None,
        })
        .unwrap();
    ev_tx
        .send(tool_call_ev(
            "s-active-unsol",
            "sa-unsol-2",
            "invoke_subagent",
            "Worker",
            json!({"Role": "Worker", "TypeName": "research"}),
        ))
        .unwrap();
    ev_tx
        .send(tool_update_ev(
            "s-active-unsol",
            "sa-unsol-2",
            "invoke_subagent",
            "completed",
            "Created the following subagent:\n{\"conversationId\":\"sa-live\"}",
        ))
        .unwrap();

    tokio::time::sleep(Duration::from_millis(90)).await;
    ev_tx
        .send(DriverEvent::UsageUpdate {
            session_id: "s-active-unsol".into(),
            used: 200,
            size: 1000,
            parent_tool_use_id: None,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    let mut sub_early = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        sub_early.push(ev);
    }
    assert!(
        !sub_early.iter().any(|e| matches!(
            e,
            TuiEngineEvent::TurnCompleted { thread_id, .. } if thread_id == &main.thread_id
        )),
        "confirmed running subagent launched in unsolicited wakeup must suppress premature finalization: {sub_early:?}"
    );

    drop(ev_tx);
    h.await.unwrap();
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn unsolicited_thought_tool_and_permission_resolve_arm_quiet_deadline() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    engine.set_test_quiet_timeout(Duration::from_millis(45));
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
        "s-arm-quiet".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    {
        let mut state = engine.runtime.lock().unwrap();
        state.active_acp_sessions.insert(
            main.thread_id.clone(),
            super::ActiveAcpSession {
                provider_id: "stub".into(),
                driver_scope_key: "default".into(),
                session_id: "s-arm-quiet".into(),
                driver_gen: 1,
                supports_image_prompts: false,
                model: None, mode: None, effort: None,
                config_options: Vec::new(), available_commands: Vec::new(),
                commands_settled: true,
                has_legacy_model: false, has_legacy_mode: false,
                pending_landmarks: Vec::new(), plan_entries: Vec::new(),
                context_usage: None,
                cmd_tx: cmd_tx.clone(),
                commands_notify: Arc::new(Notify::new()),
                listener_handle: None,
            },
        );
    }

    // 1. Unsolicited ThoughtChunk arms quiet_deadline and finalizes cleanly.
    ev_tx
        .send(DriverEvent::ThoughtChunk {
            session_id: "s-arm-quiet".into(),
            text: "silent thought".into(), parent_tool_use_id: None,
        })
        .unwrap();
    wait_for_turn_completed(
        &mut rx,
        &main.thread_id,
        "ThoughtChunk-only unsolicited wakeup must arm quiet_deadline and finalize",
    )
    .await;

    // 2. Unsolicited ToolCall + ToolCallUpdate(completed) arms quiet_deadline and finalizes cleanly.
    ev_tx
        .send(tool_call_ev(
            "s-arm-quiet",
            "tc-only-1",
            "read_file",
            "Read",
            json!({"path": "Cargo.toml"}),
        ))
        .unwrap();
    ev_tx
        .send(tool_update_ev(
            "s-arm-quiet",
            "tc-only-1",
            "read_file",
            "completed",
            "ok",
        ))
        .unwrap();
    wait_for_turn_completed(
        &mut rx,
        &main.thread_id,
        "ToolCall-only unsolicited wakeup must arm quiet_deadline and finalize",
    )
    .await;

    // 3. Unsolicited ToolCall + PermissionRequested clears quiet_deadline; resolve_permission re-arms it!
    ev_tx
        .send(tool_call_ev("s-arm-quiet", "tc-perm-unsol", "run_cmd", "Run", json!({})))
        .unwrap();
    ev_tx
        .send(DriverEvent::PermissionRequested {
            session_id: "s-arm-quiet".into(),
            request_id: json!(501),
            tool_call_id: "tc-perm-unsol".into(),
            tool_name: "run_cmd".into(),
            title: "Run".into(),
            args: json!({}),
            kind: None,
            claude_tool_name: None,
            options: vec![AcpPermissionOption {
                option_id: "allow_once".into(),
                name: "Allow".into(),
                kind: "allow_once".into(),
            }],
        })
        .unwrap();

    let req_id = timeout(Duration::from_secs(1), async {
        loop {
            if let Some(TuiEngineEvent::PermissionRequested { request_id, .. }) = rx.recv().await
            {
                return request_id;
            }
        }
    })
    .await
    .expect("PermissionRequested");

    // Wait > quiet_timeout while awaiting permission -> must NOT finalize yet.
    tokio::time::sleep(Duration::from_millis(90)).await;
    assert_eq!(
        engine.runtime.storage.get_thread(&tid).unwrap().unwrap().status,
        ThreadStatus::PermissionRequired
    );

    engine
        .resolve_permission(PermissionDecisionPayload::simple(req_id, true))
        .await
        .expect("resolve_permission");
    ev_tx
        .send(tool_update_ev(
            "s-arm-quiet",
            "tc-perm-unsol",
            "run_cmd",
            "completed",
            "ok",
        ))
        .unwrap();

    wait_for_turn_completed(
        &mut rx,
        &main.thread_id,
        "resolve_permission while unsolicited must re-arm quiet_deadline and finalize",
    )
    .await;
    assert_eq!(
        engine.runtime.storage.get_thread(&tid).unwrap().unwrap().status,
        ThreadStatus::Idle
    );

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
    let _ = driver.shutdown().await;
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
            text: "from-req".into(), parent_tool_use_id: None,
        },
    );
    wait_for_turn_completed(&mut rx, &main.thread_id, "event on requested session_id must still route to thread").await;
    let transcript_after_req = engine.get_thread_transcript(&main.thread_id).await.expect("transcript");
    assert_eq!(transcript_after_req.last().map(|t| t.content.as_str()), Some("from-req"));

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
        factory.spawn_counts.lock().unwrap().get("/tmp/fast").copied(),
        Some(1)
    );

    timeout(
        Duration::from_millis(250),
        runtime.cancel_session("scope-fast", "s1"),
    )
    .await
    .expect("cancel_session must not be starved by slow scope handshake")
    .expect("cancel_session ok");

    slow_block.notify_waiters();
    slow_task.await.unwrap().expect("slow task ok");
    runtime.shutdown_driver().await;
}

#[tokio::test]
async fn hydrate_summaries_populates_hydrated_thread_status() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let second = engine
        .create_root_thread(Some("Streaming Thread"))
        .await
        .expect("second");
    let main_tid: ThreadId = parse_typed_id(&main.thread_id).expect("main_tid");
    let second_tid: ThreadId = parse_typed_id(&second.thread_id).expect("second_tid");

    engine
        .runtime
        .storage
        .update_thread_status(&main_tid, ThreadStatus::PermissionRequired)
        .expect("set perm required");
    engine
        .runtime
        .storage
        .update_thread_status(&second_tid, ThreadStatus::Streaming)
        .expect("set streaming");

    let port = EngineClientPort::new_with_mode(engine, InitialSessionMode::Agent);
    let session = port.hydrate_session().await.expect("hydrate_session");
    let main_hydrated = session
        .threads
        .iter()
        .find(|t| t.id == main.thread_id)
        .expect("main hydrated");
    let second_hydrated = session
        .threads
        .iter()
        .find(|t| t.id == second.thread_id)
        .expect("second hydrated");

    assert_eq!(main_hydrated.status, ThreadStatus::PermissionRequired);
    assert_eq!(second_hydrated.status, ThreadStatus::Streaming);
}
