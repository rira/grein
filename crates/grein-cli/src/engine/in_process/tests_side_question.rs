use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpMcpServer, AcpPermissionOption, AcpSessionCapabilities, AcpSessionInfo,
    AcpSpawnConfig, AgentDriver, AgentDriverError, AgentDriverFactory, DriverEvent,
};
use grein_core::model::AuthorRole;
use grein_core::port::dto::{EngineStreamEvent, SideQuestionContextMode};
use grein_core::port::outbound::SessionRepository;
use grein_core::storage::sqlite::SqliteStorage;
use serde_json::json;
use tokio::sync::{mpsc, Notify};

use super::super::ports::{AgentTurnPort, ThreadUseCasePort};
use super::super::types::{parse_typed_id, AcpBackendConfig, EngineError};
use super::{ActiveAcpSession, EngineDependencies, InProcessEngine, SessionListenerCmd};

#[derive(Default)]
struct RecordedDriverCalls {
    new_sessions: Vec<(Option<String>, usize)>,
    fork_sessions: Vec<(String, usize)>,
    prompts: Vec<(String, String)>,
    permissions: Vec<(serde_json::Value, Option<String>)>,
    cancelled: Vec<String>,
    closed: Vec<String>,
}

enum PromptMode {
    Immediate,
    Delayed {
        started: Arc<Notify>,
        release: Arc<Notify>,
        keep_open: bool,
    },
    OpenStream {
        senders: Mutex<Vec<mpsc::UnboundedSender<DriverEvent>>>,
    },
}

struct FakeSideQuestionDriver {
    supports_fork: bool,
    calls: Arc<Mutex<RecordedDriverCalls>>,
    emit_permission: bool,
    prompt_mode: PromptMode,
}

#[async_trait]
impl AgentDriver for FakeSideQuestionDriver {
    fn is_running(&self) -> bool {
        true
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        Ok(AcpInitializeResult {
            protocol_version: 1,
            session_capabilities: AcpSessionCapabilities {
                fork: self.supports_fork,
                ..Default::default()
            },
            ..Default::default()
        })
    }

    async fn authenticate(&self, _method_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn new_session(
        &self,
        cwd: &Path,
        system_prompt_append: Option<&str>,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        self.new_session_with_mcp(cwd, system_prompt_append, &[])
            .await
    }

    async fn new_session_with_mcp(
        &self,
        _cwd: &Path,
        system_prompt_append: Option<&str>,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        let mut guard = self.calls.lock().unwrap();
        let idx = guard.new_sessions.len() + 1;
        guard
            .new_sessions
            .push((system_prompt_append.map(str::to_string), mcp_servers.len()));
        Ok(AcpSessionInfo {
            session_id: format!("sq-new-{idx}"),
            ..Default::default()
        })
    }

    async fn fork_session(
        &self,
        session_id: &str,
        _cwd: &Path,
        mcp_servers: &[AcpMcpServer],
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        let mut guard = self.calls.lock().unwrap();
        let idx = guard.fork_sessions.len() + 1;
        guard
            .fork_sessions
            .push((session_id.to_string(), mcp_servers.len()));
        Ok(AcpSessionInfo {
            session_id: format!("sq-fork-{idx}"),
            ..Default::default()
        })
    }

    async fn send_prompt(
        &self,
        session_id: &str,
        prompt: &str,
    ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, AgentDriverError> {
        self.calls
            .lock()
            .unwrap()
            .prompts
            .push((session_id.to_string(), prompt.to_string()));
        match &self.prompt_mode {
            PromptMode::Immediate => {
                let (tx, rx) = mpsc::unbounded_channel();
                if self.emit_permission {
                    let _ = tx.send(DriverEvent::PermissionRequested {
                        request_id: json!(77),
                        session_id: session_id.to_string(),
                        tool_call_id: "tc-1".into(),
                        tool_name: "bash".into(),
                        title: "Run bash".into(),
                        args: json!({}),
                        kind: None,
                        claude_tool_name: None,
                        options: vec![AcpPermissionOption {
                            option_id: "allow".into(),
                            name: "Allow".into(),
                            kind: "allow_once".into(),
                        }],
                    });
                }
                let _ = tx.send(DriverEvent::ThoughtChunk {
                    session_id: session_id.to_string(),
                    text: "thinking".into(),
                    parent_tool_use_id: None,
                });
                let _ = tx.send(DriverEvent::StreamChunk {
                    session_id: session_id.to_string(),
                    text: format!("ans:{prompt}"),
                    parent_tool_use_id: None,
                });
                let _ = tx.send(DriverEvent::PromptCompleted {
                    session_id: session_id.to_string(),
                    stop_reason: "end_turn".into(),
                    usage: None,
                });
                Ok(rx)
            }
            PromptMode::Delayed {
                started,
                release,
                keep_open,
            } => {
                let registered = release.notified();
                tokio::pin!(registered);
                registered.as_mut().enable();
                started.notify_waiters();
                registered.await;
                let (tx, rx) = mpsc::unbounded_channel();
                let _ = tx.send(DriverEvent::StreamChunk {
                    session_id: session_id.to_string(),
                    text: format!("late:{prompt}"),
                    parent_tool_use_id: None,
                });
                if *keep_open {
                    std::mem::forget(tx);
                } else {
                    let _ = tx.send(DriverEvent::PromptCompleted {
                        session_id: session_id.to_string(),
                        stop_reason: "end_turn".into(),
                        usage: None,
                    });
                }
                Ok(rx)
            }
            PromptMode::OpenStream { senders } => {
                let (tx, rx) = mpsc::unbounded_channel();
                senders.lock().unwrap().push(tx);
                Ok(rx)
            }
        }
    }

    async fn respond_permission(
        &self,
        request_id: serde_json::Value,
        option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        self.calls
            .lock()
            .unwrap()
            .permissions
            .push((request_id, option_id.map(str::to_string)));
        Ok(())
    }

    async fn cancel_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
        self.calls
            .lock()
            .unwrap()
            .cancelled
            .push(session_id.to_string());
        Ok(())
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
        self.calls
            .lock()
            .unwrap()
            .closed
            .push(session_id.to_string());
        Ok(())
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        Ok(())
    }
}

struct FakeDriverFactory(Arc<FakeSideQuestionDriver>);

#[async_trait]
impl AgentDriverFactory for FakeDriverFactory {
    async fn spawn(
        &self,
        _config: &AcpSpawnConfig,
    ) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.0) as Arc<dyn AgentDriver>)
    }
}

fn make_engine_with_mode(
    supports_fork: bool,
    emit_permission: bool,
    prompt_mode: PromptMode,
) -> (InProcessEngine, Arc<Mutex<RecordedDriverCalls>>) {
    let calls = Arc::new(Mutex::new(RecordedDriverCalls::default()));
    let driver = Arc::new(FakeSideQuestionDriver {
        supports_fork,
        calls: Arc::clone(&calls),
        emit_permission,
        prompt_mode,
    });
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let cwd = std::env::temp_dir();
    let mut deps = EngineDependencies::for_storage(
        storage as Arc<dyn SessionRepository>,
        cwd.clone(),
        Some(AcpBackendConfig {
            command: "fake-acp".into(),
            args: vec![],
            auth_method: None,
            cwd,
        }),
    );
    deps.agent_factory = Arc::new(FakeDriverFactory(driver));
    (
        InProcessEngine::with_dependencies(deps).expect("engine"),
        calls,
    )
}

fn make_engine(
    supports_fork: bool,
    emit_permission: bool,
) -> (InProcessEngine, Arc<Mutex<RecordedDriverCalls>>) {
    make_engine_with_mode(supports_fork, emit_permission, PromptMode::Immediate)
}

#[tokio::test]
async fn btw_uses_fork_when_supported_is_nonblocking_and_autodenies_permissions() {
    let (engine, calls) = make_engine(true, true);
    let main = engine.ensure_main_thread().await.expect("main");
    let tid = parse_typed_id(&main.thread_id).expect("tid");
    let leaf = parse_typed_id(&main.active_leaf_id).expect("leaf");
    engine
        .runtime
        .persist_node_and_advance_leaf(tid, leaf, AuthorRole::User, "parent turn".into())
        .expect("seed user node");
    let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<SessionListenerCmd>();
    {
        let scope_key = {
            let thread = engine.runtime.storage.get_thread(&tid).unwrap().unwrap();
            engine.runtime.driver_scope_key_for_thread(&thread)
        };
        let mut state = engine.runtime.lock().unwrap();
        state.active_acp_sessions.insert(
            main.thread_id.clone(),
            ActiveAcpSession {
                provider_id: "default".into(),
                driver_scope_key: scope_key,
                session_id: "parent-acp-1".into(),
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
                cmd_tx,
                commands_notify: Arc::new(Notify::new()),
                listener_handle: None,
            },
        );
    }

    let _turn_lock = engine
        .runtime
        .acquire_thread_turn_lock(&main.thread_id)
        .await
        .expect("lock");
    let mut rx = engine.subscribe_tui_events();

    let dispatch = engine
        .submit_side_question(
            Some(&main.thread_id),
            Some("sq-btw-1"),
            "why is sky blue?",
            SideQuestionContextMode::Btw,
            None,
        )
        .await
        .expect("submit btw");
    assert_eq!(dispatch.question_id, "sq-btw-1");
    assert_eq!(dispatch.acp_session_id, "sq-fork-1");

    let mut completed = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await {
            assert!(
                !matches!(ev, EngineStreamEvent::PermissionRequested { .. }),
                "side question must never surface PermissionRequested to TUI"
            );
            if let EngineStreamEvent::SideQuestionCompleted { .. } = ev {
                completed = Some(ev);
                break;
            }
        }
    }
    assert_eq!(
        completed,
        Some(EngineStreamEvent::SideQuestionCompleted {
            question_id: "sq-btw-1".into(),
            acp_session_id: "sq-fork-1".into(),
            answer: "ans:why is sky blue?".into(),
            context_mode: SideQuestionContextMode::Btw,
        })
    );

    let followup = engine
        .submit_side_question(
            Some(&main.thread_id),
            Some("sq-btw-2"),
            "follow up",
            SideQuestionContextMode::Btw,
            Some("sq-fork-1"),
        )
        .await
        .expect("followup");
    assert_eq!(followup.acp_session_id, "sq-fork-1");

    engine
        .close_side_question(Some(&main.thread_id), "sq-fork-1")
        .await
        .expect("close");

    {
        let recorded = calls.lock().unwrap();
        assert_eq!(recorded.fork_sessions, vec![("parent-acp-1".into(), 0)]);
        assert!(recorded.new_sessions.is_empty());
        assert_eq!(recorded.permissions, vec![(json!(77), None)]);
        assert_eq!(recorded.cancelled, vec!["sq-fork-1".to_string()]);
        assert_eq!(recorded.closed, vec!["sq-fork-1".to_string()]);
    }

    let transcript = engine
        .get_thread_transcript(&main.thread_id)
        .await
        .expect("transcript");
    assert_eq!(transcript.len(), 1);
    assert_eq!(transcript[0].content, "parent turn");
}

#[tokio::test]
async fn btw_falls_back_to_context_compiler_and_ask_is_context_free() {
    let (engine, calls) = make_engine(false, false);
    let main = engine.ensure_main_thread().await.expect("main");
    let tid = parse_typed_id(&main.thread_id).expect("tid");
    let leaf = parse_typed_id(&main.active_leaf_id).expect("leaf");
    engine
        .runtime
        .persist_node_and_advance_leaf(tid, leaf, AuthorRole::User, "secret parent context".into())
        .expect("seed");

    let btw = engine
        .submit_side_question(
            Some(&main.thread_id),
            None,
            "btw question",
            SideQuestionContextMode::Btw,
            None,
        )
        .await
        .expect("btw");
    assert_eq!(btw.acp_session_id, "sq-new-1");

    let ask = engine
        .submit_side_question(
            Some(&main.thread_id),
            None,
            "ask question",
            SideQuestionContextMode::Ask,
            None,
        )
        .await
        .expect("ask");
    assert_eq!(ask.acp_session_id, "sq-new-2");

    let recorded = calls.lock().unwrap();
    assert!(recorded.fork_sessions.is_empty());
    assert_eq!(recorded.new_sessions.len(), 2);
    let btw_append = recorded.new_sessions[0]
        .0
        .as_deref()
        .expect("btw fallback must pass compiled context");
    assert!(btw_append.contains("secret parent context"));
    assert_eq!(recorded.new_sessions[0].1, 0);
    assert_eq!(recorded.new_sessions[1], (None, 0));
}

#[tokio::test]
async fn agent_options_waits_for_concurrent_session_commands_when_turn_lock_busy() {
    let (engine, _calls) = make_engine(false, false);
    let main = engine.ensure_main_thread().await.expect("main");
    let turn_lock = engine
        .runtime
        .acquire_thread_turn_lock(&main.thread_id)
        .await
        .expect("lock");
    let runtime = Arc::clone(&engine.runtime);
    let tid_str = main.thread_id.clone();

    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(35)).await;
        let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<SessionListenerCmd>();
        let notify = Arc::new(Notify::new());
        {
            let mut state = runtime.lock().unwrap();
            state.active_acp_sessions.insert(
                tid_str.clone(),
                ActiveAcpSession {
                    provider_id: "default".into(),
                    driver_scope_key: "scope".into(),
                    session_id: "s-busy".into(),
                    driver_gen: 1,
                    supports_image_prompts: false,
                    model: None,
                    mode: None,
                    effort: None,
                    config_options: Vec::new(),
                    available_commands: vec![grein_core::port::dto::AgentSlashCommand {
                        name: "compact".into(),
                        description: "Compact".into(),
                        arg_hint: Some("[focus]".into()),
                    }],
                    commands_settled: true,
                    has_legacy_model: false,
                    has_legacy_mode: false,
                    pending_landmarks: Vec::new(),
                    plan_entries: Vec::new(),
                    context_usage: None,
                    cmd_tx,
                    commands_notify: Arc::clone(&notify),
                    listener_handle: None,
                },
            );
        }
        notify.notify_waiters();
        drop(turn_lock);
    });

    let opts = engine
        .agent_options(&main.thread_id)
        .await
        .expect("agent_options");
    assert_eq!(opts.available_commands.len(), 1);
    assert_eq!(opts.available_commands[0].name, "compact");
    assert_eq!(
        opts.available_commands[0].arg_hint.as_deref(),
        Some("[focus]")
    );
}

#[tokio::test]
async fn close_side_question_racing_send_prompt_cancels_closes_and_suppresses_events() {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (engine, calls) = make_engine_with_mode(
        false,
        false,
        PromptMode::Delayed {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
            keep_open: false,
        },
    );
    let engine = Arc::new(engine);
    let mut rx = engine.subscribe_tui_events();

    let started_wait = started.notified();
    tokio::pin!(started_wait);
    started_wait.as_mut().enable();

    let engine_submit = Arc::clone(&engine);
    let submit_handle = tokio::spawn(async move {
        engine_submit
            .submit_side_question(
                None,
                Some("sq-race-1"),
                "in flight prompt",
                SideQuestionContextMode::Ask,
                None,
            )
            .await
    });

    started_wait.await;
    engine
        .close_side_question(None, "sq-race-1")
        .await
        .expect("close while send_prompt suspended");
    release.notify_waiters();

    submit_handle
        .await
        .expect("join")
        .expect("submit finishes cleanly");

    tokio::time::sleep(Duration::from_millis(50)).await;
    while let Ok(ev) = rx.try_recv() {
        assert!(
            !matches!(
                ev,
                EngineStreamEvent::SideQuestionChunk { .. }
                    | EngineStreamEvent::SideQuestionCompleted { .. }
            ),
            "closed in-flight side question must not emit forwarder events: {ev:?}"
        );
    }
    let recorded = calls.lock().unwrap();
    assert!(recorded.cancelled.iter().any(|s| s == "sq-new-1"));
    assert!(recorded.closed.iter().any(|s| s == "sq-new-1"));
}

#[tokio::test]
async fn followup_registers_qid_rejects_overlap_and_close_wakes_parked_forwarder() {
    let senders = Mutex::new(Vec::new());
    let (engine, calls) = make_engine_with_mode(false, false, PromptMode::OpenStream { senders });

    let first = engine
        .submit_side_question(
            None,
            Some("sq-open-1"),
            "first",
            SideQuestionContextMode::Ask,
            None,
        )
        .await
        .expect("first submit");
    assert_eq!(first.acp_session_id, "sq-new-1");

    // Overlapping follow-up while first turn is still active on sq-new-1 must be rejected.
    let err = engine
        .submit_side_question(
            None,
            Some("sq-open-overlap"),
            "overlap",
            SideQuestionContextMode::Ask,
            Some("sq-new-1"),
        )
        .await
        .expect_err("overlapping followup must be rejected");
    assert!(
        matches!(err, EngineError::InvalidParams(_)),
        "unexpected err: {err:?}"
    );

    // Complete turn 1 via another session test isn't needed if we close by sq-open-1, OR test wakeup directly:
    // Close while forwarder is parked waiting on open rx (no channel close, no events).
    engine
        .close_side_question(None, "sq-open-1")
        .await
        .expect("close parked");
    {
        let recorded = calls.lock().unwrap();
        assert_eq!(recorded.cancelled, vec!["sq-new-1".to_string()]);
        assert_eq!(recorded.closed, vec!["sq-new-1".to_string()]);
    }

    // Now test follow-up QID registration when turn 1 completes cleanly:
    let (engine2, calls2) = make_engine(false, false);
    let mut rx2 = engine2.subscribe_tui_events();
    let d1 = engine2
        .submit_side_question(
            None,
            Some("sq-seq-1"),
            "turn 1",
            SideQuestionContextMode::Ask,
            None,
        )
        .await
        .expect("d1");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(EngineStreamEvent::SideQuestionCompleted { .. })) =
            tokio::time::timeout(Duration::from_millis(200), rx2.recv()).await
        {
            break;
        }
    }
    tokio::task::yield_now().await;

    let d2 = engine2
        .submit_side_question(
            None,
            Some("sq-seq-2"),
            "turn 2",
            SideQuestionContextMode::Ask,
            Some(&d1.acp_session_id),
        )
        .await
        .expect("d2");
    assert_eq!(d2.acp_session_id, d1.acp_session_id);

    // Close by follow-up question_id instead of acp_session_id!
    engine2
        .close_side_question(None, "sq-seq-2")
        .await
        .expect("close by followup qid");
    let recorded2 = calls2.lock().unwrap();
    assert_eq!(recorded2.cancelled, vec![d1.acp_session_id.clone()]);
    assert_eq!(recorded2.closed, vec![d1.acp_session_id]);
}
