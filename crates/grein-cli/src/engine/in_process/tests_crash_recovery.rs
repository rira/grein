use grein_core::model::{
    AnchorId, AuthorRole, ConversationNode, NodeId, RaceId, ThreadId, ThreadStatus,
};
use grein_core::port::dto::{
    EngineStreamEvent, LiveThreadPhase, RaceApplyPreflight, RaceSnapshot, RaceStatus,
    RacerSnapshot, RacerStatus,
};
use grein_core::storage::sqlite::SqliteStorage;

use super::super::types::parse_typed_id;
use crate::engine::{
    AgentTurnPort, EngineError, InProcessEngine, PermissionDecisionPayload, TerminalPtyUseCasePort,
    ThreadUseCasePort,
};

fn build_test_racer(
    slot: u8,
    thread_id: ThreadId,
    status: RacerStatus,
    live_phase: Option<LiveThreadPhase>,
) -> RacerSnapshot {
    RacerSnapshot {
        slot,
        thread_id,
        provider_id: Some("claude".to_string()),
        model_override: None,
        effort_override: None,
        label: Some(format!("Racer {slot}")),
        worktree_path: None,
        branch_name: None,
        status,
        live_phase,
        started_at_ms: Some(1_000),
        ended_at_ms: None,
        elapsed_ms: None,
        files_changed: 0,
        insertions: 0,
        deletions: 0,
        input_tokens: 0,
        output_tokens: 0,
        preflight: Some(RaceApplyPreflight::Clean),
        error: None,
    }
}

fn seed_running_race(
    storage: &SqliteStorage,
    parent_thread_id: ThreadId,
    fork_node_id: NodeId,
    racer0_tid: ThreadId,
    racer1_tid: ThreadId,
) -> RaceId {
    let race_id = RaceId::new_v7();
    let race = RaceSnapshot {
        id: race_id,
        parent_thread_id,
        fork_node_id,
        prompt: "Test race".to_string(),
        workspace_root: "/tmp/ws".to_string(),
        base_cwd: "/tmp/ws".to_string(),
        base_ref: None,
        base_branch: Some("main".to_string()),
        base_dirty: false,
        status: RaceStatus::Running,
        winner_thread_id: None,
        resolution_mode: None,
        created_at_ms: 1_000,
        resolved_at_ms: None,
        racers: vec![
            build_test_racer(
                0,
                racer0_tid,
                RacerStatus::WaitingPermission,
                Some(LiveThreadPhase::PermissionRequired {
                    tool_name: Some("bash".to_string()),
                }),
            ),
            build_test_racer(
                1,
                racer1_tid,
                RacerStatus::Running,
                Some(LiveThreadPhase::Thinking {
                    snippet: Some("working".to_string()),
                    elapsed_s: 2,
                }),
            ),
        ],
    };
    storage.upsert_race(&race).expect("upsert_race");
    race_id
}

#[tokio::test]
async fn resolve_permission_unknown_request_id_returns_not_found() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let err = engine
        .resolve_permission(PermissionDecisionPayload::simple("unknown-req-123", true))
        .await
        .expect_err("unknown permission request_id must error");
    assert!(matches!(err, EngineError::NotFound(_)));
}

#[tokio::test]
async fn in_process_engine_shutdown_aborts_pty_notifier_and_clears_active_pty_sessions() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let _term = engine
        .create_terminal(Some(&main.thread_id), Some("term"), None, 24, 80)
        .await
        .expect("create_terminal");

    assert!(
        !engine
            .runtime
            .active_pty_sessions
            .lock()
            .unwrap()
            .is_empty(),
        "expected active PTY session before shutdown"
    );
    assert!(
        engine.runtime.pty_notifier_handle.lock().unwrap().is_some(),
        "expected pty_notifier_handle before shutdown"
    );

    engine.shutdown().await;

    assert!(
        engine
            .runtime
            .active_pty_sessions
            .lock()
            .unwrap()
            .is_empty(),
        "shutdown must close active PTY sessions"
    );
    assert!(
        engine.runtime.pty_notifier_handle.lock().unwrap().is_none(),
        "shutdown must take and abort pty_notifier_handle"
    );
}

#[tokio::test]
async fn startup_reconciles_inflight_threads_and_running_races_while_preserving_error_threads() {
    let storage = SqliteStorage::in_memory().expect("in_memory sqlite");
    let root = ConversationNode::new_root(AuthorRole::User, "startup reconcile");
    storage.insert_node(&root).expect("insert_node");

    let streaming_tid = storage
        .create_thread(root.id.0, AnchorId::new().0)
        .expect("streaming thread");
    let perm_tid = storage
        .create_thread_with_parent(root.id, AnchorId::new(), Some("perm"), Some(streaming_tid))
        .expect("perm thread");
    let error_tid = storage
        .create_thread_with_parent(root.id, AnchorId::new(), Some("err"), Some(streaming_tid))
        .expect("error thread");
    let racer0_tid = storage
        .create_thread_with_parent(root.id, AnchorId::new(), Some("r0"), Some(streaming_tid))
        .expect("racer0 thread");
    let racer1_tid = storage
        .create_thread_with_parent(root.id, AnchorId::new(), Some("r1"), Some(streaming_tid))
        .expect("racer1 thread");

    storage
        .update_thread_status(streaming_tid.0, ThreadStatus::Streaming)
        .expect("set streaming");
    storage
        .update_thread_status(perm_tid.0, ThreadStatus::PermissionRequired)
        .expect("set permission_required");
    storage
        .update_thread_status(error_tid.0, ThreadStatus::Error)
        .expect("set error");
    storage
        .update_thread_status(racer0_tid.0, ThreadStatus::PermissionRequired)
        .expect("set racer0 permission_required");
    storage
        .update_thread_status(racer1_tid.0, ThreadStatus::Streaming)
        .expect("set racer1 streaming");

    let race_id = seed_running_race(&storage, streaming_tid, root.id, racer0_tid, racer1_tid);

    let engine = InProcessEngine::from_storage(storage).expect("from_storage");

    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&streaming_tid.0)
            .expect("get streaming")
            .expect("streaming exists")
            .status,
        ThreadStatus::Idle
    );
    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&perm_tid.0)
            .expect("get perm")
            .expect("perm exists")
            .status,
        ThreadStatus::Idle
    );
    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&error_tid.0)
            .expect("get error")
            .expect("error exists")
            .status,
        ThreadStatus::Error
    );

    let race = engine
        .runtime
        .storage
        .get_race(&race_id)
        .expect("get_race")
        .expect("race exists");
    assert_eq!(race.status, RaceStatus::Cancelled);
    assert!(race.resolved_at_ms.is_some());
    assert_eq!(race.racers.len(), 2);
    for racer in &race.racers {
        assert_eq!(racer.status, RacerStatus::Cancelled);
        assert_eq!(racer.live_phase, None);
        assert!(racer.ended_at_ms.is_some());
        assert_eq!(
            racer.error.as_deref(),
            Some("Interrupted by process restart")
        );
    }

    engine.shutdown().await;
}

#[tokio::test]
async fn cancel_turn_on_orphaned_streaming_thread_resets_status_and_emits_events() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid = parse_typed_id::<ThreadId>(&main.thread_id).expect("tid");

    engine
        .runtime
        .storage
        .update_thread_status(&tid, ThreadStatus::Streaming)
        .expect("set orphaned streaming status");

    let mut rx = engine.subscribe_tui_events();
    engine
        .cancel_turn(&main.thread_id)
        .await
        .expect("cancel_turn on orphaned thread");

    let persisted = engine
        .runtime
        .storage
        .get_thread(&tid.0)
        .expect("get_thread")
        .expect("thread exists");
    assert_eq!(persisted.status, ThreadStatus::Idle);

    let mut saw_idle_status = false;
    let mut saw_turn_cancelled = false;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            EngineStreamEvent::ThreadStatusChanged { thread_id, status }
                if thread_id == main.thread_id && status == "idle" =>
            {
                saw_idle_status = true;
            }
            EngineStreamEvent::TurnCancelled { thread_id, .. } if thread_id == main.thread_id => {
                saw_turn_cancelled = true;
            }
            _ => {}
        }
    }
    assert!(saw_idle_status, "expected ThreadStatusChanged(idle)");
    assert!(saw_turn_cancelled, "expected TurnCancelled");

    engine.shutdown().await;
}

#[tokio::test]
async fn shutdown_clears_non_idle_thread_statuses() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let main_tid = parse_typed_id::<ThreadId>(&main.thread_id).expect("main_tid");

    let child_raw = engine
        .fork_thread_with_title(Some(&main.thread_id), Some("worker"))
        .await
        .expect("fork child");
    let child_tid = parse_typed_id::<ThreadId>(&child_raw.thread_id).expect("child_tid");

    let err_raw = engine
        .fork_thread_with_title(Some(&main.thread_id), Some("err"))
        .await
        .expect("fork err child");
    let err_tid = parse_typed_id::<ThreadId>(&err_raw.thread_id).expect("err_tid");

    engine
        .runtime
        .storage
        .update_thread_status(&main_tid, ThreadStatus::Streaming)
        .expect("set main streaming");
    engine
        .runtime
        .storage
        .update_thread_status(&child_tid, ThreadStatus::PermissionRequired)
        .expect("set child permission_required");
    engine
        .runtime
        .storage
        .update_thread_status(&err_tid, ThreadStatus::Error)
        .expect("set err error");

    engine.shutdown().await;

    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&main_tid.0)
            .expect("get main")
            .expect("main exists")
            .status,
        ThreadStatus::Idle
    );
    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&child_tid.0)
            .expect("get child")
            .expect("child exists")
            .status,
        ThreadStatus::Idle
    );
    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&err_tid.0)
            .expect("get err")
            .expect("err exists")
            .status,
        ThreadStatus::Error
    );
}

#[tokio::test]
async fn cancel_turn_on_idle_and_error_thread_emits_reconcile_status_without_turn_cancelled() {
    use std::sync::Arc;
    use tokio::sync::{mpsc, Notify};

    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid = parse_typed_id::<ThreadId>(&main.thread_id).expect("tid");
    let mut rx = engine.subscribe_tui_events();

    engine
        .cancel_turn(&main.thread_id)
        .await
        .expect("cancel_turn on idle thread");
    let mut idle_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        idle_events.push(ev);
    }
    assert!(idle_events.iter().any(|e| matches!(
        e,
        EngineStreamEvent::ThreadStatusChanged { thread_id, status }
            if thread_id == &main.thread_id && status == "idle"
    )));
    assert!(!idle_events
        .iter()
        .any(|e| matches!(e, EngineStreamEvent::TurnCancelled { .. })));

    engine
        .runtime
        .storage
        .update_thread_status(&tid, ThreadStatus::Error)
        .expect("set error status");
    engine
        .cancel_turn(&main.thread_id)
        .await
        .expect("cancel_turn on error thread");
    let mut err_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        err_events.push(ev);
    }
    assert!(err_events.iter().any(|e| matches!(
        e,
        EngineStreamEvent::ThreadStatusChanged { thread_id, status }
            if thread_id == &main.thread_id && status == "error"
    )));
    assert!(!err_events
        .iter()
        .any(|e| matches!(e, EngineStreamEvent::TurnCancelled { .. })));
    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&tid)
            .expect("get_thread")
            .expect("exists")
            .status,
        ThreadStatus::Error
    );

    engine
        .runtime
        .storage
        .update_thread_status(&tid, ThreadStatus::Idle)
        .expect("reset idle");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = super::tests_listener::dummy_driver().await;
    let (_ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = super::listener::spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-idle-reconcile".into(),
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
                session_id: "s-idle-reconcile".into(),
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
    }

    engine
        .cancel_turn(&main.thread_id)
        .await
        .expect("cancel_turn with active idle session");
    let ev = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Some(e @ EngineStreamEvent::ThreadStatusChanged { .. }) => return e,
                Some(_) => {}
                None => panic!("event bus closed"),
            }
        }
    })
    .await
    .expect("expected ThreadStatusChanged reconciliation from idle listener");
    assert!(matches!(
        ev,
        EngineStreamEvent::ThreadStatusChanged { thread_id, status }
            if thread_id == main.thread_id && status == "idle"
    ));

    engine.runtime.lock().unwrap().active_acp_sessions.clear();
    drop(cmd_tx);
    let _ = h.await;
    let _ = driver.shutdown().await;
    engine.shutdown().await;
}

#[tokio::test]
async fn cancel_unsolicited_unacked_emits_idle_only_when_matching_session_is_free() {
    use std::sync::Arc;
    use tokio::sync::{mpsc, Notify};

    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let mut rx = engine.subscribe_tui_events();

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    drop(cmd_rx); // causes CancelUnsolicited send to fail -> unacked fallback path
    engine.runtime.lock().unwrap().active_acp_sessions.insert(
        main.thread_id.clone(),
        super::ActiveAcpSession {
            provider_id: "stub".into(),
            driver_scope_key: "default".into(),
            session_id: "s-unacked".into(),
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

    let saw_idle = |rx: &mut mpsc::Receiver<EngineStreamEvent>, tid: &str| {
        let mut found = false;
        while let Ok(ev) = rx.try_recv() {
            if matches!(
                ev,
                EngineStreamEvent::ThreadStatusChanged { thread_id, status }
                    if thread_id == tid && status == "idle"
            ) {
                found = true;
            }
        }
        found
    };

    // 1. Free + matching session emits idle.
    engine.cancel_turn(&main.thread_id).await.expect("cancel 1");
    assert!(saw_idle(&mut rx, &main.thread_id));

    // 2. Busy in turn_queues skips idle reconcile.
    engine
        .runtime
        .turn_queues
        .increment_direct_active(&main.thread_id);
    engine.cancel_turn(&main.thread_id).await.expect("cancel 2");
    assert!(!saw_idle(&mut rx, &main.thread_id));
    engine.runtime.turn_queues.remove_thread(&main.thread_id);

    // 3. Held thread_locks skips idle reconcile.
    let guard = engine
        .runtime
        .thread_locks
        .try_acquire(&main.thread_id)
        .unwrap()
        .expect("lock free");
    engine.cancel_turn(&main.thread_id).await.expect("cancel 3");
    assert!(!saw_idle(&mut rx, &main.thread_id));
    drop(guard);

    engine.runtime.lock().unwrap().active_acp_sessions.clear();
    engine.shutdown().await;
}

#[tokio::test]
async fn startup_cancel_drains_pending_permissions_and_emits_permissions_cleared() {
    use grein_acp::ToolInvocationRequest;
    use grein_core::port::dto::SpanPhase;
    use std::sync::Arc;

    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let driver = super::tests_listener::dummy_driver().await;
    let mut rx = engine.subscribe_tui_events();

    engine
        .runtime
        .span_collector
        .on_stream_event(&EngineStreamEvent::UserTurnStarted {
            thread_id: main.thread_id.clone(),
            queue_id: None,
            user_node_id: "u-sc".into(),
            content: "go".into(),
            attachment_count: 0,
        });
    engine
        .runtime
        .span_collector
        .on_stream_event(&EngineStreamEvent::PermissionRequested {
            request_id: "s-sc:99".into(),
            description: "allow?".into(),
            thread_id: Some(main.thread_id.clone()),
            tool_name: Some("bash".into()),
            options: Vec::new(),
        });
    engine.runtime.lock().unwrap().pending_permissions.insert(
        "s-sc:99".into(),
        super::PendingPermissionRecord {
            driver: Arc::clone(&driver),
            json_rpc_id: serde_json::json!(99),
            options: Vec::new(),
            session_id: "s-sc".into(),
            thread_id: main.thread_id.clone(),
            request: ToolInvocationRequest::new("bash", serde_json::json!({})),
            policy_gate: None,
        },
    );
    let _token = engine.runtime.startup_cancels.register(&main.thread_id);
    while rx.try_recv().is_ok() {}

    engine
        .cancel_turn(&main.thread_id)
        .await
        .expect("cancel during startup");

    assert!(engine
        .runtime
        .lock()
        .unwrap()
        .pending_permissions
        .is_empty());
    let mut saw_cleared = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(
            ev,
            EngineStreamEvent::PermissionsCleared { thread_id } if thread_id == main.thread_id
        ) {
            saw_cleared = true;
        }
    }
    assert!(saw_cleared);
    let span = engine
        .runtime
        .span_collector
        .list_spans(&main.thread_id)
        .expect("spans")
        .into_iter()
        .find(|s| s.span_id == "perm:s-sc:99")
        .expect("perm span");
    assert_eq!(span.phase, SpanPhase::Cancelled);

    let _ = driver.shutdown().await;
    engine.shutdown().await;
}
