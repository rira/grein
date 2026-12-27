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
            commands_settled: true,
            has_legacy_model: false,
            has_legacy_mode: false,
            pending_landmarks: Vec::new(),
            plan_entries: Vec::new(),
            context_usage: None,
            cmd_tx,
            commands_notify: Arc::new(tokio::sync::Notify::new()),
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
    insert_test_acp_session(
        &engine,
        &main.thread_id,
        "s-mode",
        Some("auto"),
        cmd_tx.clone(),
    );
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

    let send_perm =
        |id: u64, tool: &str, kind: &str, claude: Option<&str>, args: serde_json::Value| {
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

    let wait_for_responses = |expected_len: usize| {
        let rec_driver = Arc::clone(&rec_driver);
        async move {
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    if rec_driver.responses.lock().unwrap().len() >= expected_len {
                        return;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("timed out waiting for driver permission responses");
        }
    };

    for (idx, mode) in ["auto", "bypassPermissions", "dontAsk"]
        .into_iter()
        .enumerate()
    {
        set_mode(mode);
        let base = (idx as u64 + 1) * 10;
        send_perm(
            base + 1,
            "Bash",
            "execute",
            Some("Bash"),
            json!({ "command": "ls" }),
        );
        send_perm(
            base + 2,
            "Bash",
            "execute",
            Some("Bash"),
            json!({ "command": "rm -rf /" }),
        );
        send_perm(base + 3, "dangerous_tool", "edit", None, json!({}));
        wait_for_responses(3).await;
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
        send_perm(
            base + 1,
            "write_file",
            "edit",
            Some("Edit"),
            json!({ "Path": "a.rs" }),
        );
        send_perm(base + 2, "dangerous_tool", "edit", None, json!({}));
        send_perm(
            base + 3,
            "Bash",
            "execute",
            Some("Bash"),
            json!({ "command": "cargo test" }),
        );
        let mut prompted = false;
        tokio::time::timeout(Duration::from_secs(2), async {
            while !prompted {
                match tokio::time::timeout(Duration::from_millis(20), rx.recv()).await {
                    Ok(Some(TuiEngineEvent::PermissionRequested {
                        tool_name: Some(ref t),
                        ..
                    })) if t == "Bash" => {
                        prompted = true;
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        panic!("event bus closed while waiting for Bash prompt under {mode}")
                    }
                    Err(_) => {}
                }
            }
        })
        .await
        .expect("Bash must prompt under accept-edits mode");
        wait_for_responses(2).await;
        assert_eq!(
            rec_driver.take(),
            vec![
                (json!(base + 1), Some("allow_once".into())),
                (json!(base + 2), Some("reject_once".into())),
            ],
            "mode {mode}"
        );
        assert!(prompted, "Bash must prompt under {mode}");
    }

    for (idx, mode) in ["default", "plan"].into_iter().enumerate() {
        set_mode(mode);
        let base = (idx as u64 + 6) * 10;
        send_perm(
            base + 1,
            "write_file",
            "edit",
            Some("Edit"),
            json!({ "Path": "b.rs" }),
        );
        let mut prompted = false;
        tokio::time::timeout(Duration::from_secs(2), async {
            while !prompted {
                match tokio::time::timeout(Duration::from_millis(20), rx.recv()).await {
                    Ok(Some(TuiEngineEvent::PermissionRequested {
                        tool_name: Some(ref t),
                        ..
                    })) if t == "Edit" => {
                        prompted = true;
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        panic!("event bus closed while waiting for Edit prompt under {mode}")
                    }
                    Err(_) => {}
                }
            }
        })
        .await
        .expect("Edit must prompt under default/plan mode");
        tokio::task::yield_now().await;
        assert!(
            rec_driver.take().is_empty(),
            "write must prompt under {mode}"
        );
        assert!(prompted, "Edit must prompt under {mode}");
    }

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
}

#[tokio::test]
async fn is_thread_in_isolated_worktree_detects_injected_sandbox_shadow_base() {
    let temp = tempfile::tempdir().expect("tempdir");
    let workspace_dir = temp.path().join("workspace");
    let shadow_base = temp.path().join("sandbox_shadow");
    let shadow_cwd = shadow_base.join("demo-thread");
    std::fs::create_dir_all(&workspace_dir).expect("mkdir ws");
    std::fs::create_dir_all(&shadow_cwd).expect("mkdir shadow");

    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let mut deps = EngineDependencies::for_storage(storage, workspace_dir, None);
    deps.shadow_base_dir = Some(shadow_base);
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    let root = engine
        .create_root_thread_in_cwd(Some("Shadow"), Some(&shadow_cwd.to_string_lossy()))
        .await
        .expect("root");
    let tid: ThreadId = parse_typed_id(&root.thread_id).expect("tid");

    assert!(
        super::listener::is_thread_in_isolated_worktree(&engine.runtime, tid),
        "sandbox shadow path under injected shadow_base_dir must be detected as isolated worktree"
    );
}

#[tokio::test]
async fn merge_thread_syncs_active_listener_leaf_before_unsolicited_turn() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let initial_leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    insert_test_acp_session(
        &engine,
        &main.thread_id,
        "s-sync-leaf",
        None,
        cmd_tx.clone(),
    );

    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-sync-leaf".into(),
        Arc::clone(&driver),
        initial_leaf,
        ev_rx,
        cmd_rx,
    );

    let branch = engine
        .fork_thread_with_title(Some(&main.thread_id), Some("child"))
        .await
        .expect("fork");
    engine
        .merge_thread_with_summary(
            &branch.thread_id,
            Some(&main.thread_id),
            Some("merged work"),
        )
        .await
        .expect("merge");

    let after_merge = engine.runtime.storage.get_thread(&tid).unwrap().unwrap();
    let landmark_leaf = after_merge.active_leaf_id;
    assert_ne!(landmark_leaf, initial_leaf);

    // Emit unsolicited agent text after merge without any PrepareSolicited call.
    ev_tx
        .send(DriverEvent::StreamChunk {
            session_id: "s-sync-leaf".into(),
            text: "unsolicited reply after merge".into(),
            parent_tool_use_id: None,
        })
        .unwrap();
    // Wait slightly, then close stream so listener finalizes the unsolicited turn.
    tokio::time::sleep(Duration::from_millis(20)).await;
    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();

    let after_unsolicited = engine.runtime.storage.get_thread(&tid).unwrap().unwrap();
    let assistant_node = engine
        .runtime
        .storage
        .get_node(&after_unsolicited.active_leaf_id)
        .unwrap()
        .unwrap();
    assert_eq!(assistant_node.content, "unsolicited reply after merge");
    assert_eq!(
        assistant_node.parent_id,
        Some(landmark_leaf),
        "unsolicited turn after merge must chain onto landmark_leaf, not pre-merge leaf"
    );
}

#[tokio::test]
async fn focus_workspace_emits_thread_deleted_when_root_group_rolls_back() {
    use grein_core::model::ThreadKind;
    use grein_workspace::port::{PtySpawnerPort, TerminalPtyHandle};

    struct FailingPtySpawner;
    impl PtySpawnerPort for FailingPtySpawner {
        fn spawn_with_env(
            &self,
            _cwd: &Path,
            _rows: u16,
            _cols: u16,
            _shell_override: Option<&str>,
            _extra_env: &[(&str, &str)],
            _on_update: Arc<dyn Fn() + Send + Sync>,
        ) -> std::io::Result<Arc<dyn TerminalPtyHandle>> {
            Err(std::io::Error::other("pty spawn boom"))
        }
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let ws = temp.path().join("ws");
    std::fs::create_dir_all(&ws).expect("mkdir ws");

    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let mut deps = EngineDependencies::for_storage(storage, ws.clone(), None);
    deps.pty_spawner = Arc::new(FailingPtySpawner);
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    let mut rx = engine.subscribe_tui_events();

    let err = engine
        .focus_or_create_workspace_for_mode_and_profile(&ws, ThreadKind::Terminal, None)
        .await
        .expect_err("failing pty spawner must fail focus");
    assert!(err.to_string().contains("pty spawn boom"));

    let mut created_group_id = None;
    let mut deleted_ids = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        match ev {
            TuiEngineEvent::ThreadCreated { thread } => {
                created_group_id = Some(thread.id);
            }
            TuiEngineEvent::ThreadDeleted { thread_id, .. } => {
                deleted_ids.push(thread_id);
            }
            _ => {}
        }
    }
    let gid = created_group_id.expect("group ThreadCreated must have been emitted");
    assert!(
        deleted_ids.contains(&gid),
        "ThreadDeleted must be emitted for rolled-back root group {gid}; got {deleted_ids:?}"
    );
}

#[tokio::test]
async fn test_listener_prompt_completed_reemits_cached_agent_options_and_commands() {
    use grein_core::port::dto::{AgentConfigChoice, AgentConfigOption, AgentSlashCommand};

    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;
    let mut rx = engine.subscribe_tui_events();

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    insert_test_acp_session(&engine, &main.thread_id, "s-opts", None, cmd_tx.clone());
    {
        let mut state = engine.runtime.lock().unwrap();
        let entry = state.active_acp_sessions.get_mut(&main.thread_id).unwrap();
        entry.config_options = vec![AgentConfigOption {
            id: "mode".into(),
            name: "Mode".into(),
            category: Some("mode".into()),
            current_value: "code".into(),
            options: vec![AgentConfigChoice {
                value: "code".into(),
                name: "Code".into(),
                description: None,
            }],
        }];
        entry.available_commands = vec![AgentSlashCommand {
            name: "cost".into(),
            description: "Show session cost".into(),
            arg_hint: None,
        }];
    }

    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-opts".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "s-opts".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::AgentConfigUpdated { thread_id, config_options }
            if thread_id == &main.thread_id && config_options.iter().any(|o| o.id == "mode")
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::AgentCommandsUpdated { thread_id, commands }
            if thread_id == &main.thread_id && commands.iter().any(|c| c.name == "cost")
    )));

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn listener_drains_queued_events_before_start_solicited_and_syncs_user_leaf() {
    use grein_core::model::{AuthorRole, ConversationNode};
    use tokio::sync::oneshot;

    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let pre_user_leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-bias".into(),
        Arc::clone(&driver),
        pre_user_leaf,
        ev_rx,
        cmd_rx,
    );

    // Pause listener briefly? No, send stale events and StartSolicited in same turn before yielding!
    let user_node = ConversationNode::new(
        NodeId::new(),
        Some(pre_user_leaf),
        AuthorRole::User,
        "fresh user".into(),
    );
    engine.runtime.storage.insert_node(&user_node).unwrap();
    engine
        .runtime
        .storage
        .update_thread_leaf(&tid, &user_node.id)
        .unwrap();

    // Queue stale PromptCompleted on events channel AND StartSolicited on cmd channel
    // before listener gets polled; biased select must drain stale PromptCompleted first!
    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "s-bias".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        })
        .unwrap();
    let (done_tx, mut done_rx) = oneshot::channel();
    let (ack_tx, ack_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::StartSolicited {
            user_node_id: user_node.id,
            done_tx,
            ack_tx,
        })
        .unwrap();
    ack_rx.await.unwrap();

    // Stale PromptCompleted must NOT have completed done_rx!
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(
        done_rx.try_recv().is_err(),
        "stale PromptCompleted before StartSolicited must not complete the new solicited turn"
    );

    ev_tx
        .send(DriverEvent::StreamChunk {
            session_id: "s-bias".into(),
            text: "fresh reply".into(),
            parent_tool_use_id: None,
        })
        .unwrap();
    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "s-bias".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        })
        .unwrap();

    let leaf = done_rx.await.unwrap().expect("turn completes");
    let asst = engine.runtime.storage.get_node(&leaf).unwrap().unwrap();
    assert_eq!(asst.content, "fresh reply");
    assert_eq!(asst.parent_id, Some(user_node.id));

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn listener_unsolicited_after_user_node_insert_does_not_fork_onto_pre_user_leaf() {
    use grein_core::model::{AuthorRole, ConversationNode};

    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let pre_user_leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-leaf-gap".into(),
        Arc::clone(&driver),
        pre_user_leaf,
        ev_rx,
        cmd_rx,
    );

    let user_node = ConversationNode::new(
        NodeId::new(),
        Some(pre_user_leaf),
        AuthorRole::User,
        "user prompt".into(),
    );
    engine.runtime.storage.insert_node(&user_node).unwrap();
    engine
        .runtime
        .storage
        .update_thread_leaf(&tid, &user_node.id)
        .unwrap();

    // Even before StartSolicited arrives, an unsolicited chunk finalized on EOF must chain onto user_node!
    ev_tx
        .send(DriverEvent::StreamChunk {
            session_id: "s-leaf-gap".into(),
            text: "early reply".into(),
            parent_tool_use_id: None,
        })
        .unwrap();
    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();

    let thread = engine.runtime.storage.get_thread(&tid).unwrap().unwrap();
    let asst = engine
        .runtime
        .storage
        .get_node(&thread.active_leaf_id)
        .unwrap()
        .unwrap();
    assert_eq!(asst.content, "early reply");
    assert_eq!(
        asst.parent_id,
        Some(user_node.id),
        "unsolicited assistant node must chain onto active user_node, not stale pre_user_leaf"
    );

    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn listener_prompt_completed_unsolicited_reloads_storage_leaf() {
    use grein_core::model::{AuthorRole, ConversationNode};

    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let stale_leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-unsolicited-complete".into(),
        Arc::clone(&driver),
        stale_leaf,
        ev_rx,
        cmd_rx,
    );

    let external_node = ConversationNode::new(
        NodeId::new(),
        Some(stale_leaf),
        AuthorRole::User,
        "external leaf update".into(),
    );
    engine.runtime.storage.insert_node(&external_node).unwrap();
    engine
        .runtime
        .storage
        .update_thread_leaf(&tid, &external_node.id)
        .unwrap();

    ev_tx
        .send(DriverEvent::StreamChunk {
            session_id: "s-unsolicited-complete".into(),
            text: "unsolicited reply".into(),
            parent_tool_use_id: None,
        })
        .unwrap();
    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "s-unsolicited-complete".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        })
        .unwrap();
    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();

    let thread = engine.runtime.storage.get_thread(&tid).unwrap().unwrap();
    let asst = engine
        .runtime
        .storage
        .get_node(&thread.active_leaf_id)
        .unwrap()
        .unwrap();
    assert_eq!(asst.content, "unsolicited reply");
    assert_eq!(
        asst.parent_id,
        Some(external_node.id),
        "PromptCompleted in unsolicited phase must reload active leaf from storage"
    );

    let _ = driver.shutdown().await;
}
