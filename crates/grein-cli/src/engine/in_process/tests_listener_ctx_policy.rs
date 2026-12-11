use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use grein_acp::{
    AcpPermissionOption, AcpSpawnConfig, AcpUsage, AgentDriver, AgentDriverError,
    AgentDriverFactory, DriverEvent, PermissionPolicyPort, PolicyGate, SecurityPolicy,
    StdioAgentDriverFactory,
};
use grein_core::model::{NodeId, ThreadId};
use grein_core::port::dto::{ContextUsage, TuiEngineEvent};
use grein_core::storage::sqlite::SqliteStorage;
use serde_json::json;
use tokio::sync::mpsc;

use super::super::ports::ThreadUseCasePort;
use super::super::types::parse_typed_id;
use super::listener::spawn_session_listener;
use super::{ActiveAcpSession, EngineDependencies, InProcessEngine, SessionListenerCmd};

async fn dummy_driver() -> Arc<dyn AgentDriver> {
    let factory = StdioAgentDriverFactory::new();
    let cfg = AcpSpawnConfig::new("sh", ["-c", "cat"]);
    factory.spawn(&cfg).await.expect("spawn cat")
}

fn insert_test_acp_session(
    engine: &InProcessEngine,
    thread_id: &str,
    session_id: &str,
    mode: Option<&str>,
    cmd_tx: mpsc::UnboundedSender<SessionListenerCmd>,
) {
    let mut state = engine.runtime.lock().unwrap();
    state.active_acp_sessions.insert(
        thread_id.to_string(),
        ActiveAcpSession {
            provider_id: "test".into(),
            driver_scope_key: "test".into(),
            session_id: session_id.to_string(),
            driver_gen: 1,
            supports_image_prompts: false,
            model: None,
            mode: mode.map(str::to_string),
            effort: None,
            config_options: Vec::new(),
            available_commands: Vec::new(),
            has_legacy_model: false,
            has_legacy_mode: false,
            pending_landmarks: Vec::new(),
            plan_entries: Vec::new(),
            context_usage: None,
            cmd_tx,
            listener_handle: None,
        },
    );
}

#[tokio::test]
async fn test_listener_usage_ignores_child_and_separates_billed_tokens_from_context() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;
    let mut rx = engine.subscribe_tui_events();

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    insert_test_acp_session(&engine, &main.thread_id, "s-ctx", None, cmd_tx.clone());

    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-ctx".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    ev_tx
        .send(DriverEvent::UsageUpdate {
            session_id: "s-ctx".into(),
            used: 150_000,
            size: 1_000_000,
            parent_tool_use_id: None,
        })
        .unwrap();
    ev_tx
        .send(DriverEvent::UsageUpdate {
            session_id: "s-ctx".into(),
            used: 2_400_000,
            size: 1_000_000,
            parent_tool_use_id: Some("tc-subagent-1".into()),
        })
        .unwrap();
    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "s-ctx".into(),
            stop_reason: "end_turn".into(),
            usage: Some(AcpUsage {
                input_tokens: 2_000_000,
                output_tokens: 400_000,
                cached_read_tokens: 0,
                cached_write_tokens: 0,
                thought_tokens: 0,
                total_tokens: 2_400_000,
            }),
        })
        .unwrap();

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }

    let ctx_events: Vec<ContextUsage> = events
        .iter()
        .filter_map(|ev| match ev {
            TuiEngineEvent::ContextUsageUpdated { thread_id, usage }
                if thread_id == &main.thread_id =>
            {
                Some(*usage)
            }
            _ => None,
        })
        .collect();
    assert_eq!(ctx_events, vec![ContextUsage::new(150_000, 1_000_000)]);

    assert!(events.iter().any(|ev| matches!(
        ev,
        TuiEngineEvent::TurnCompleted {
            thread_id,
            billed_tokens: Some(2_400_000),
        } if thread_id == &main.thread_id
    )));

    let stored_ctx = engine
        .runtime
        .lock()
        .unwrap()
        .active_acp_sessions
        .get(&main.thread_id)
        .and_then(|s| s.context_usage);
    assert_eq!(stored_ctx, Some(ContextUsage::new(150_000, 1_000_000)));
    let _ = driver.shutdown().await;
}

struct RecordingPermissionDriver {
    responses: std::sync::Mutex<Vec<(serde_json::Value, Option<String>)>>,
}

impl RecordingPermissionDriver {
    fn new() -> Self {
        Self {
            responses: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn take(&self) -> Vec<(serde_json::Value, Option<String>)> {
        std::mem::take(&mut *self.responses.lock().unwrap())
    }
}

#[async_trait::async_trait]
impl AgentDriver for RecordingPermissionDriver {
    fn is_running(&self) -> bool {
        true
    }

    async fn initialize(&self) -> Result<grein_acp::AcpInitializeResult, AgentDriverError> {
        unreachable!("not used")
    }

    async fn authenticate(&self, _method_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn new_session(
        &self,
        _cwd: &Path,
        _system_prompt_append: Option<&str>,
    ) -> Result<grein_acp::AcpSessionInfo, AgentDriverError> {
        unreachable!("not used")
    }

    async fn send_prompt(
        &self,
        _session_id: &str,
        _prompt: &str,
    ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, AgentDriverError> {
        Ok(mpsc::unbounded_channel().1)
    }

    fn subscribe_session(&self, _session_id: &str) -> mpsc::UnboundedReceiver<DriverEvent> {
        mpsc::unbounded_channel().1
    }

    async fn respond_permission(
        &self,
        request_id: serde_json::Value,
        option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        self.responses
            .lock()
            .unwrap()
            .push((request_id, option_id.map(str::to_string)));
        Ok(())
    }

    async fn cancel_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn close_session(&self, _session_id: &str) -> Result<(), AgentDriverError> {
        Ok(())
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        Ok(())
    }
}

#[tokio::test]
async fn test_listener_permission_gate_honors_live_acp_session_mode_with_deny_override() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    let policy = SecurityPolicy::builder()
        .deny_tools(vec!["dangerous_tool".into()])
        .deny_commands(vec!["rm -rf*".into()])
        .build();
    deps.policy = Some(Arc::new(PolicyGate::new(policy)) as Arc<dyn PermissionPolicyPort>);
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let rec_driver = Arc::new(RecordingPermissionDriver::new());
    let driver: Arc<dyn AgentDriver> = rec_driver.clone();
    let mut rx = engine.subscribe_tui_events();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    insert_test_acp_session(&engine, &main.thread_id, "s-mode", Some("auto"), cmd_tx.clone());
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-mode".into(),
        driver,
        leaf,
        ev_rx,
        cmd_rx,
    );

    let send_perm = |id: u64, tool: &str, kind: &str, claude: Option<&str>, args: serde_json::Value| {
        ev_tx
            .send(DriverEvent::PermissionRequested {
                request_id: json!(id),
                session_id: "s-mode".into(),
                tool_call_id: format!("tc-{id}"),
                tool_name: tool.into(),
                title: tool.into(),
                args,
                kind: Some(kind.into()),
                claude_tool_name: claude.map(str::to_string),
                options: vec![
                    AcpPermissionOption {
                        option_id: "allow_once".into(),
                        name: "Allow".into(),
                        kind: "allow_once".into(),
                    },
                    AcpPermissionOption {
                        option_id: "reject_once".into(),
                        name: "Deny".into(),
                        kind: "reject_once".into(),
                    },
                ],
            })
            .unwrap();
    };
    let set_mode = |m: &str| {
        engine
            .runtime
            .lock()
            .unwrap()
            .active_acp_sessions
            .get_mut(&main.thread_id)
            .unwrap()
            .mode = Some(m.into());
    };

    for (idx, mode) in ["auto", "bypassPermissions", "dontAsk"].into_iter().enumerate() {
        set_mode(mode);
        let base = (idx as u64 + 1) * 10;
        send_perm(base + 1, "Bash", "execute", Some("Bash"), json!({ "command": "ls" }));
        send_perm(base + 2, "Bash", "execute", Some("Bash"), json!({ "command": "rm -rf /" }));
        send_perm(base + 3, "dangerous_tool", "edit", None, json!({}));
        tokio::time::sleep(Duration::from_millis(35)).await;
        assert_eq!(
            rec_driver.take(),
            vec![
                (json!(base + 1), Some("allow_once".into())),
                (json!(base + 2), Some("reject_once".into())),
                (json!(base + 3), Some("reject_once".into())),
            ],
            "mode {mode}"
        );
    }

    for (idx, mode) in ["accept-edits", "acceptEdits"].into_iter().enumerate() {
        set_mode(mode);
        let base = (idx as u64 + 4) * 10;
        send_perm(base + 1, "write_file", "edit", Some("Edit"), json!({ "Path": "a.rs" }));
        send_perm(base + 2, "dangerous_tool", "edit", None, json!({}));
        send_perm(base + 3, "Bash", "execute", Some("Bash"), json!({ "command": "cargo test" }));
        tokio::time::sleep(Duration::from_millis(35)).await;
        assert_eq!(
            rec_driver.take(),
            vec![
                (json!(base + 1), Some("allow_once".into())),
                (json!(base + 2), Some("reject_once".into())),
            ],
            "mode {mode}"
        );
        let mut prompted = false;
        while let Ok(ev) = rx.try_recv() {
            if matches!(
                ev,
                TuiEngineEvent::PermissionRequested {
                    tool_name: Some(ref t),
                    ..
                } if t == "Bash"
            ) {
                prompted = true;
            }
        }
        assert!(prompted, "Bash must prompt under {mode}");
    }

    for (idx, mode) in ["default", "plan"].into_iter().enumerate() {
        set_mode(mode);
        let base = (idx as u64 + 6) * 10;
        send_perm(base + 1, "write_file", "edit", Some("Edit"), json!({ "Path": "b.rs" }));
        tokio::time::sleep(Duration::from_millis(35)).await;
        assert!(rec_driver.take().is_empty(), "write must prompt under {mode}");
        let mut prompted = false;
        while let Ok(ev) = rx.try_recv() {
            if matches!(
                ev,
                TuiEngineEvent::PermissionRequested {
                    tool_name: Some(ref t),
                    ..
                } if t == "Edit"
            ) {
                prompted = true;
            }
        }
        assert!(prompted, "Edit must prompt under {mode}");
    }

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
}
