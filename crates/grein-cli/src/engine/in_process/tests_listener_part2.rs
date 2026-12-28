use std::sync::Arc;
use std::time::Duration;

use grein_acp::{
    AcpPermissionOption, AgentDriver, AgentDriverFactory, DriverEvent, StdioAgentDriverFactory,
    ToolInvocationRequest,
};
use grein_core::model::{AuthorRole, ConversationNode, NodeId, ThreadId};
use grein_core::port::dto::TuiEngineEvent;
use grein_core::storage::sqlite::SqliteStorage;
use serde_json::json;
use tokio::sync::{mpsc, oneshot};

use super::super::ports::{AgentTurnPort, ThreadUseCasePort};
use super::super::types::{parse_typed_id, RegisteredAgentProvider};
use super::listener::spawn_session_listener;
use super::tests_listener::dummy_driver;
use super::{EngineDependencies, InProcessEngine, PendingPermissionRecord, SessionListenerCmd};
use crate::subagent_watch::SubagentWatcher;

fn make_pending_permission(
    driver: &Arc<dyn AgentDriver>,
    session_id: &str,
    thread_id: &str,
) -> PendingPermissionRecord {
    PendingPermissionRecord {
        driver: Arc::clone(driver),
        json_rpc_id: json!(1),
        options: vec![AcpPermissionOption {
            option_id: "allow".into(),
            name: "Allow".into(),
            kind: "allow_once".into(),
        }],
        session_id: session_id.to_string(),
        thread_id: thread_id.to_string(),
        request: ToolInvocationRequest::new("run_cmd", json!({})),
        policy_gate: None,
    }
}

#[tokio::test]
async fn test_delete_thread_prunes_pending_permissions() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let other = engine
        .create_root_thread(Some("Other"))
        .await
        .expect("other");
    let driver = dummy_driver().await;

    {
        let mut state = engine.runtime.lock().unwrap();
        state.pending_permissions.insert(
            "sess-other:1".into(),
            make_pending_permission(&driver, "sess-other", &other.thread_id),
        );
        state.pending_permissions.insert(
            "sess-main:1".into(),
            make_pending_permission(&driver, "sess-main", &main.thread_id),
        );
    }

    engine
        .delete_thread(&other.thread_id)
        .await
        .expect("delete other");

    {
        let state = engine.runtime.lock().unwrap();
        assert!(
            !state.pending_permissions.contains_key("sess-other:1"),
            "pending permission for deleted thread must be pruned"
        );
        assert!(
            state.pending_permissions.contains_key("sess-main:1"),
            "pending permission for unrelated thread must remain"
        );
    }
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn test_reset_thread_acp_session_and_switch_provider_prune_pending_permissions() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let brain_root = temp.path().join("brain");
    let observer: Arc<dyn crate::subagent_watch::SubagentObserverPort> =
        SubagentWatcher::unattached(brain_root);
    let factory: Arc<dyn AgentDriverFactory> = Arc::new(StdioAgentDriverFactory::new());
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.providers = vec![
        RegisteredAgentProvider {
            id: "provider-a".into(),
            plugin_id: "p-a".into(),
            display_name: "Provider A".into(),
            kind: "acp".into(),
            available: true,
            executable: Some("sh".into()),
            args: vec!["-c".into(), "cat".into()],
            auth_method: None,
            install_hint: None,
            driver_factory: Arc::clone(&factory),
            subagent_observer: Arc::clone(&observer),
            quota_provider: None,
        },
        RegisteredAgentProvider {
            id: "provider-b".into(),
            plugin_id: "p-b".into(),
            display_name: "Provider B".into(),
            kind: "acp".into(),
            available: true,
            executable: Some("sh".into()),
            args: vec!["-c".into(), "cat".into()],
            auth_method: None,
            install_hint: None,
            driver_factory: Arc::clone(&factory),
            subagent_observer: Arc::clone(&observer),
            quota_provider: None,
        },
    ];
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    let t1 = engine.ensure_main_thread().await.expect("main");
    let t2 = engine.create_root_thread(Some("T2")).await.expect("t2");
    let t1_tid: ThreadId = parse_typed_id(&t1.thread_id).expect("t1_tid");
    let driver = dummy_driver().await;

    // 1. Direct reset_thread_acp_session prunes pending permissions for that thread/session
    {
        let mut state = engine.runtime.lock().unwrap();
        state.pending_permissions.insert(
            "sess-reset:1".into(),
            make_pending_permission(&driver, "sess-reset", &t1.thread_id),
        );
        state.pending_permissions.insert(
            "sess-keep:1".into(),
            make_pending_permission(&driver, "sess-keep", &t2.thread_id),
        );
    }
    engine
        .runtime
        .reset_thread_acp_session(t1_tid, &t1.thread_id)
        .await
        .expect("reset_thread_acp_session");
    {
        let state = engine.runtime.lock().unwrap();
        assert!(
            !state.pending_permissions.contains_key("sess-reset:1"),
            "reset_thread_acp_session must prune pending permissions for reset thread"
        );
        assert!(state.pending_permissions.contains_key("sess-keep:1"));
    }

    // 2. switch_thread_provider triggers reset and prunes pending permissions
    {
        let mut state = engine.runtime.lock().unwrap();
        state.pending_permissions.insert(
            "sess-switch:1".into(),
            make_pending_permission(&driver, "sess-switch", &t1.thread_id),
        );
    }
    engine
        .switch_thread_provider(&t1.thread_id, "provider-b")
        .await
        .expect("switch_thread_provider");
    {
        let state = engine.runtime.lock().unwrap();
        assert!(
            !state.pending_permissions.contains_key("sess-switch:1"),
            "switch_thread_provider must prune stale pending permissions"
        );
        assert!(state.pending_permissions.contains_key("sess-keep:1"));
    }

    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn test_listener_user_message_chunk_surfaces_local_command_output_and_ignores_plain_echo() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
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
        "s-local-cmd".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    let user_node =
        ConversationNode::new(NodeId::new(), Some(leaf), AuthorRole::User, "/cost".into());
    engine.runtime.storage.insert_node(&user_node).unwrap();
    engine
        .runtime
        .storage
        .update_thread_leaf(&tid, &user_node.id)
        .unwrap();

    let (done_tx, done_rx) = oneshot::channel();
    let (ack_tx, ack_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::StartSolicited {
            user_node_id: user_node.id,
            done_tx,
            ack_tx,
        })
        .unwrap();
    ack_rx.await.unwrap();

    ev_tx
        .send(DriverEvent::UserMessageChunk {
            session_id: "s-local-cmd".into(),
            text: "plain user prompt echo".into(),
        })
        .unwrap();
    ev_tx
        .send(DriverEvent::UserMessageChunk {
            session_id: "s-local-cmd".into(),
            text: "<local-command-stdout>Session cost: ".into(),
        })
        .unwrap();
    ev_tx.send(DriverEvent::UserMessageChunk { session_id: "s-local-cmd".into(), text: "$0.04</local-command-stdout><local-command-stderr>warn: cache miss</local-command-stderr>".into() }).unwrap();
    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "s-local-cmd".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        })
        .unwrap();

    done_rx.await.unwrap().expect("turn ok");
    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();

    let mut streamed = String::new();
    while let Ok(ev) = rx.try_recv() {
        if let TuiEngineEvent::StreamChunk { thread_id, content } = ev {
            if thread_id == main.thread_id {
                streamed.push_str(&content);
            }
        }
    }
    assert!(!streamed.contains("plain user prompt echo"), "{streamed:?}");
    assert!(streamed.contains("Session cost: $0.04"), "{streamed:?}");
    assert!(streamed.contains("warn: cache miss"), "{streamed:?}");
    let transcript = engine.get_thread_transcript(&main.thread_id).await.unwrap();
    let last_msg = transcript.last().map(|t| t.content.as_str()).unwrap_or("");
    assert!(
        last_msg.contains("Session cost: $0.04") && last_msg.contains("warn: cache miss"),
        "{last_msg:?}"
    );
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn test_listener_error_and_eof_cleanup_active_subagents_per_thread_only() {
    use grein_core::port::dto::SubagentStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    let watcher = SubagentWatcher::with_timings_unattached(
        temp.path().join("brain"),
        Duration::from_millis(500),
        Duration::from_millis(30),
    );
    deps.subagent_observer = watcher.clone();
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    engine.set_subagent_removal_delay(Duration::from_millis(30));
    watcher.attach_emitter(engine.runtime.event_bus.emitter_callback());

    let t1 = engine.ensure_main_thread().await.expect("main");
    let t2 = engine
        .create_root_thread(Some("Sibling"))
        .await
        .expect("sibling");
    let t1_tid: ThreadId = parse_typed_id(&t1.thread_id).expect("t1_tid");
    let t2_tid: ThreadId = parse_typed_id(&t2.thread_id).expect("t2_tid");
    let t1_leaf: NodeId = parse_typed_id(&t1.active_leaf_id).expect("t1_leaf");
    let t2_leaf: NodeId = parse_typed_id(&t2.active_leaf_id).expect("t2_leaf");
    let driver = dummy_driver().await;
    let mut rx = engine.subscribe_tui_events();

    let (ev_tx1, ev_rx1) = mpsc::unbounded_channel();
    let (cmd_tx1, cmd_rx1) = mpsc::unbounded_channel();
    let h1 = spawn_session_listener(
        Arc::clone(&engine.runtime),
        t1_tid,
        t1.thread_id.clone(),
        "s-t1".into(),
        Arc::clone(&driver),
        t1_leaf,
        ev_rx1,
        cmd_rx1,
    );
    let (ev_tx2, ev_rx2) = mpsc::unbounded_channel();
    let (cmd_tx2, cmd_rx2) = mpsc::unbounded_channel();
    let h2 = spawn_session_listener(
        Arc::clone(&engine.runtime),
        t2_tid,
        t2.thread_id.clone(),
        "s-t2".into(),
        Arc::clone(&driver),
        t2_leaf,
        ev_rx2,
        cmd_rx2,
    );

    ev_tx1
        .send(DriverEvent::ToolCall {
            session_id: "s-t1".into(),
            tool_call_id: "sa-t1".into(),
            name: "invoke_subagent".into(),
            title: "Worker1".into(),
            args: json!({"Role": "Worker1", "TypeName": "research"}),
            status: "pending".into(),
            kind: None,
            claude_tool_name: None,
            raw_input: None,
            parent_tool_use_id: None,
        })
        .unwrap();
    ev_tx2.send(DriverEvent::ToolCall { session_id: "s-t2".into(), tool_call_id: "sa-t2".into(), name: "Task".into(), title: "Worker2".into(), args: json!({"name": "Worker2", "subagent_type": "research", "run_in_background": true}), status: "pending".into(), kind: None, claude_tool_name: Some("Task".into()), raw_input: None, parent_tool_use_id: None }).unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;

    ev_tx1
        .send(DriverEvent::Error {
            session_id: Some("s-t1".into()),
            message: "session crashed".into(),
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(events.iter().any(|e| matches!(e, TuiEngineEvent::SubagentUpdated { thread_id, subagent } if thread_id == &t1.thread_id && subagent.id == "sa-t1" && subagent.status == SubagentStatus::Failed)), "{events:?}");
    assert!(!events.iter().any(|e| matches!(e, TuiEngineEvent::SubagentRemoved { thread_id, subagent_id } if thread_id == &t1.thread_id && subagent_id == "sa-t1")), "{events:?}");
    assert!(!events.iter().any(|e| matches!(e, TuiEngineEvent::SubagentUpdated { thread_id, subagent } if thread_id == &t2.thread_id && subagent.status == SubagentStatus::Failed)), "{events:?}");

    drop(ev_tx2);
    h2.await.unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    let mut eof_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        eof_events.push(ev);
    }
    assert!(eof_events.iter().any(|e| matches!(e, TuiEngineEvent::SubagentUpdated { thread_id, subagent } if thread_id == &t2.thread_id && subagent.id == "sa-t2" && subagent.status == SubagentStatus::Failed)), "{eof_events:?}");
    assert!(!eof_events.iter().any(|e| matches!(e, TuiEngineEvent::SubagentRemoved { thread_id, subagent_id } if thread_id == &t2.thread_id && subagent_id == "sa-t2")), "{eof_events:?}");
    let retained = engine.list_subagents().await.expect("list_subagents");
    assert!(retained.get(&t1.thread_id).is_some_and(|l| l
        .iter()
        .any(|s| s.id == "sa-t1" && s.status == SubagentStatus::Failed)));
    assert!(retained.get(&t2.thread_id).is_some_and(|l| l
        .iter()
        .any(|s| s.id == "sa-t2" && s.status == SubagentStatus::Failed)));

    drop(ev_tx1);
    drop(cmd_tx1);
    drop(cmd_tx2);
    h1.await.unwrap();
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn test_listener_concurrent_subagents_do_not_prematurely_finalize_siblings() {
    use grein_core::port::dto::SubagentStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let brain = temp.path().join("brain");
    let parent_log = brain.join("s-conc/.system_generated/logs/transcript.jsonl");
    let child2_log = brain.join("child-2/.system_generated/logs/transcript.jsonl");
    std::fs::create_dir_all(parent_log.parent().unwrap()).unwrap();
    std::fs::create_dir_all(child2_log.parent().unwrap()).unwrap();
    std::fs::write(&parent_log, format!("{}\n{}\n", json!({"step_index": 1, "type": "PLANNER_RESPONSE", "status": "DONE", "tool_calls": [{"name": "invoke_subagent", "args": {"Role": "Beta", "TypeName": "research"}}]}), json!({"step_index": 2, "type": "GENERIC", "status": "DONE", "content": "Created the following subagent:\n{\"conversationId\":\"child-2\",\"role\":\"Beta\",\"typeName\":\"research\"}"}))).unwrap();
    std::fs::write(
        &child2_log,
        format!(
            "{}\n",
            json!({"step_index": 1, "type": "PLANNER_RESPONSE", "thinking": "working"})
        ),
    )
    .unwrap();

    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    let watcher = SubagentWatcher::with_timings_unattached(
        brain,
        Duration::from_secs(60),
        Duration::from_millis(30),
    );
    deps.subagent_observer = watcher.clone();
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    engine.set_test_quiet_timeout(Duration::from_millis(30));
    watcher.attach_emitter(engine.runtime.event_bus.emitter_callback());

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
        "s-conc".into(),
        Arc::clone(&driver),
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

    for (id, role) in [("sa-1", "Alpha"), ("sa-2", "Beta")] {
        ev_tx
            .send(DriverEvent::ToolCall {
                session_id: "s-conc".into(),
                tool_call_id: id.into(),
                name: "invoke_subagent".into(),
                title: role.into(),
                args: json!({"Role": role, "TypeName": "research"}),
                status: "pending".into(),
                kind: None,
                claude_tool_name: None,
                raw_input: None,
                parent_tool_use_id: None,
            })
            .unwrap();
        ev_tx
            .send(DriverEvent::ToolCallUpdate {
                session_id: "s-conc".into(),
                tool_call_id: id.into(),
                name: "invoke_subagent".into(),
                title: None,
                status: "completed".into(),
                output: "spawned".into(),
                kind: None,
                claude_tool_name: None,
                raw_input: None,
                parent_tool_use_id: None,
            })
            .unwrap();
    }
    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "s-conc".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        })
        .unwrap();
    done_rx.await.unwrap().expect("turn 1");

    ev_tx
        .send(DriverEvent::StreamChunk {
            session_id: "s-conc".into(),
            text: "Alpha finished".into(),
            parent_tool_use_id: None,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(!events.iter().any(|e| matches!(e, TuiEngineEvent::SubagentUpdated { subagent, .. } if subagent.id == "sa-2" && subagent.status != SubagentStatus::Running)), "{events:?}");
    assert!(!events.iter().any(|e| matches!(e, TuiEngineEvent::SubagentRemoved { subagent_id, .. } if subagent_id == "sa-2")), "{events:?}");

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn test_prepare_and_start_solicited_from_unsolicited_cancel_pending_permissions() {
    use std::path::Path;
    use std::sync::Mutex;

    use grein_acp::{AcpInitializeResult, AcpSessionInfo, AgentDriverError};
    use grein_core::port::dto::SpanPhase;

    struct RecordingCancelPermDriver {
        responses: Mutex<Vec<(serde_json::Value, Option<String>)>>,
    }

    #[async_trait::async_trait]
    impl AgentDriver for RecordingCancelPermDriver {
        fn is_running(&self) -> bool {
            true
        }
        async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
            unreachable!("not used")
        }
        async fn authenticate(&self, _method_id: &str) -> Result<(), AgentDriverError> {
            Ok(())
        }
        async fn new_session(
            &self,
            _cwd: &Path,
            _system_prompt_append: Option<&str>,
        ) -> Result<AcpSessionInfo, AgentDriverError> {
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

    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let rec = Arc::new(RecordingCancelPermDriver {
        responses: Mutex::new(Vec::new()),
    });
    let driver: Arc<dyn AgentDriver> = rec.clone();
    let mut rx = engine.subscribe_tui_events();

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-unsol-perm".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    let send_perm = |id: u64| {
        ev_tx
            .send(DriverEvent::PermissionRequested {
                session_id: "s-unsol-perm".into(),
                request_id: json!(id),
                tool_call_id: format!("tc-{id}"),
                tool_name: "run_cmd".into(),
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
    };

    async fn wait_for_perm_key(rx: &mut mpsc::Receiver<TuiEngineEvent>) -> String {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(TuiEngineEvent::PermissionRequested { request_id, .. }) =
                    rx.recv().await
                {
                    return request_id;
                }
            }
        })
        .await
        .expect("PermissionRequested")
    }

    let has_permissions_cleared = |rx: &mut mpsc::Receiver<TuiEngineEvent>, tid: &str| {
        let mut seen = false;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, TuiEngineEvent::PermissionsCleared { thread_id } if thread_id == tid) {
                seen = true;
            }
        }
        seen
    };

    // 1. PrepareSolicited from Unsolicited cancels and prunes pending permission.
    send_perm(11);
    let key1 = wait_for_perm_key(&mut rx).await;
    let (prep_tx, prep_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::PrepareSolicited { reply_tx: prep_tx })
        .unwrap();
    prep_rx.await.unwrap();
    assert!(has_permissions_cleared(&mut rx, &main.thread_id));
    assert!(engine
        .runtime
        .lock()
        .unwrap()
        .pending_permissions
        .is_empty());
    assert_eq!(*rec.responses.lock().unwrap(), vec![(json!(11), None)]);
    let span1 = engine
        .runtime
        .span_collector
        .list_spans(&main.thread_id)
        .expect("spans")
        .into_iter()
        .find(|s| s.span_id == format!("perm:{key1}"))
        .expect("perm span");
    assert_eq!(span1.phase, SpanPhase::Cancelled);

    // 2. Direct StartSolicited from Unsolicited also cancels and prunes pending permission.
    send_perm(12);
    let key2 = wait_for_perm_key(&mut rx).await;
    let (done_tx, _done_rx) = oneshot::channel();
    let (ack_tx, ack_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::StartSolicited {
            user_node_id: leaf,
            done_tx,
            ack_tx,
        })
        .unwrap();
    ack_rx.await.unwrap();
    assert!(has_permissions_cleared(&mut rx, &main.thread_id));
    assert!(engine
        .runtime
        .lock()
        .unwrap()
        .pending_permissions
        .is_empty());
    assert_eq!(
        *rec.responses.lock().unwrap(),
        vec![(json!(11), None), (json!(12), None)]
    );
    let span2 = engine
        .runtime
        .span_collector
        .list_spans(&main.thread_id)
        .expect("spans")
        .into_iter()
        .find(|s| s.span_id == format!("perm:{key2}"))
        .expect("perm span 2");
    assert_eq!(span2.phase, SpanPhase::Cancelled);

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
}

#[tokio::test]
async fn test_prepare_solicited_and_cancel_unsolicited_wait_for_permission_cancel_ack() {
    use std::path::Path;
    use std::sync::Mutex;

    use grein_acp::{AcpInitializeResult, AcpSessionInfo, AgentDriverError};
    use tokio::sync::Notify;

    struct GatedCancelPermDriver {
        responses: Mutex<Vec<(serde_json::Value, Option<String>)>>,
        entered: Arc<Notify>,
        gate: Arc<Notify>,
    }

    #[async_trait::async_trait]
    impl AgentDriver for GatedCancelPermDriver {
        fn is_running(&self) -> bool {
            true
        }
        async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
            unreachable!("not used")
        }
        async fn authenticate(&self, _method_id: &str) -> Result<(), AgentDriverError> {
            Ok(())
        }
        async fn new_session(
            &self,
            _cwd: &Path,
            _system_prompt_append: Option<&str>,
        ) -> Result<AcpSessionInfo, AgentDriverError> {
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
            self.entered.notify_waiters();
            self.gate.notified().await;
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

    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let entered = Arc::new(Notify::new());
    let gate = Arc::new(Notify::new());
    let driver: Arc<dyn AgentDriver> = Arc::new(GatedCancelPermDriver {
        responses: Mutex::new(Vec::new()),
        entered: Arc::clone(&entered),
        gate: Arc::clone(&gate),
    });
    let mut rx = engine.subscribe_tui_events();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-gated-perm".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    let send_perm = |id: u64| {
        ev_tx
            .send(DriverEvent::PermissionRequested {
                session_id: "s-gated-perm".into(),
                request_id: json!(id),
                tool_call_id: format!("tc-{id}"),
                tool_name: "run_cmd".into(),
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
    };
    async fn wait_perm(rx: &mut mpsc::Receiver<TuiEngineEvent>) {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if matches!(
                    rx.recv().await,
                    Some(TuiEngineEvent::PermissionRequested { .. })
                ) {
                    return;
                }
            }
        })
        .await
        .expect("PermissionRequested");
    }

    // PrepareSolicited waits until respond_permission completes.
    send_perm(21);
    wait_perm(&mut rx).await;
    let entered_fut = entered.notified();
    let (prep_tx, mut prep_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::PrepareSolicited { reply_tx: prep_tx })
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), entered_fut)
        .await
        .expect("respond_permission entered for PrepareSolicited");
    assert!(prep_rx.try_recv().is_err());
    gate.notify_waiters();
    tokio::time::timeout(Duration::from_secs(2), &mut prep_rx)
        .await
        .expect("PrepareSolicited ack after gate release")
        .unwrap();

    // CancelUnsolicited waits until respond_permission completes.
    send_perm(22);
    wait_perm(&mut rx).await;
    let entered_fut = entered.notified();
    let (ack_tx, mut ack_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::CancelUnsolicited { ack_tx })
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), entered_fut)
        .await
        .expect("respond_permission entered for CancelUnsolicited");
    assert!(ack_rx.try_recv().is_err());
    gate.notify_waiters();
    tokio::time::timeout(Duration::from_secs(2), &mut ack_rx)
        .await
        .expect("CancelUnsolicited ack after gate release")
        .unwrap();

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
}

#[tokio::test]
async fn test_prepare_solicited_while_solicited_awaiting_permission_does_not_emit_idle() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = super::tests_listener::dummy_driver().await;
    let mut rx = engine.subscribe_tui_events();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-sol-perm".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    let (done_tx, _done_rx) = oneshot::channel();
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
        .send(DriverEvent::PermissionRequested {
            session_id: "s-sol-perm".into(),
            request_id: json!(31),
            tool_call_id: "tc-31".into(),
            tool_name: "run_cmd".into(),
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
    tokio::time::timeout(Duration::from_secs(2), async {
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

    while rx.try_recv().is_ok() {}
    let (prep_tx, prep_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::PrepareSolicited { reply_tx: prep_tx })
        .unwrap();
    prep_rx.await.unwrap();

    let mut saw_cleared = false;
    let mut saw_idle = false;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            TuiEngineEvent::PermissionsCleared { thread_id } if thread_id == main.thread_id => {
                saw_cleared = true;
            }
            TuiEngineEvent::ThreadStatusChanged { thread_id, status }
                if thread_id == main.thread_id && status == "idle" =>
            {
                saw_idle = true;
            }
            _ => {}
        }
    }
    assert!(saw_cleared);
    assert!(
        !saw_idle,
        "PrepareSolicited while already in Solicited phase must not emit idle"
    );

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
    let _ = driver.shutdown().await;
}
