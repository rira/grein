use std::sync::Arc;
use std::time::Duration;

use grein_acp::{AcpSpawnConfig, AgentDriver, AgentDriverFactory, DriverEvent, StdioAgentDriverFactory};
use grein_core::model::{NodeId, ThreadId};
use grein_core::port::dto::{
    SubagentSnapshot, SubagentStatus, SubagentTranscriptEntryKind, TuiEngineEvent,
};
use grein_core::storage::sqlite::SqliteStorage;
use serde_json::json;
use tokio::sync::{mpsc, oneshot};

use super::super::ports::{AgentSessionPort, AgentTurnPort, ThreadUseCasePort};
use super::super::types::{parse_typed_id, RegisteredAgentProvider};
use super::listener::spawn_session_listener;
use super::{EngineDependencies, InProcessEngine, SessionListenerCmd};
use crate::subagent_watch::{NoopSubagentObserver, SubagentObserverPort, SubagentWatcher};

async fn dummy_driver() -> Arc<dyn AgentDriver> {
    let factory = StdioAgentDriverFactory::new();
    let cfg = AcpSpawnConfig::new("sh", ["-c", "cat"]);
    factory.spawn(&cfg).await.expect("spawn cat")
}

fn running_snap(id: &str, role: &str) -> SubagentSnapshot {
    SubagentSnapshot {
        id: id.to_string(),
        role: role.to_string(),
        agent_type: "research".to_string(),
        model: None,
        activity: Some("running".to_string()),
        status: SubagentStatus::Running,
        started_at_ms: 1000,
        completed_at_ms: None,
    }
}

#[tokio::test]
async fn guard_3_reset_and_provider_switch_clear_thread_subagents_and_emit_removed() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let brain = temp.path().join("brain");
    let watcher = SubagentWatcher::unattached(brain);
    let factory: Arc<dyn AgentDriverFactory> = Arc::new(StdioAgentDriverFactory::new());

    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.subagent_observer = Arc::clone(&watcher) as Arc<dyn SubagentObserverPort>;
    deps.providers = vec![
        RegisteredAgentProvider {
            id: "prov-a".into(),
            plugin_id: "p-a".into(),
            display_name: "Prov A".into(),
            kind: "acp".into(),
            available: true,
            executable: Some("sh".into()),
            args: vec!["-c".into(), "cat".into()],
            auth_method: None,
            install_hint: None,
            driver_factory: Arc::clone(&factory),
            subagent_observer: Arc::clone(&watcher) as Arc<dyn SubagentObserverPort>,
            quota_provider: None,
        },
        RegisteredAgentProvider {
            id: "prov-b".into(),
            plugin_id: "p-b".into(),
            display_name: "Prov B".into(),
            kind: "acp".into(),
            available: true,
            executable: Some("sh".into()),
            args: vec!["-c".into(), "cat".into()],
            auth_method: None,
            install_hint: None,
            driver_factory: Arc::clone(&factory),
            subagent_observer: Arc::new(NoopSubagentObserver::new()),
            quota_provider: None,
        },
    ];
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    let t1 = engine.ensure_main_thread().await.expect("main");
    let t2 = engine.create_root_thread(Some("Sibling")).await.expect("t2");
    let mut rx = engine.subscribe_tui_events();

    watcher.register_subagent(&t1.thread_id, running_snap("sa-obs-1", "Watcher"));
    engine
        .runtime
        .record_layer1_subagent(&t1.thread_id, running_snap("sa-l1-1", "Claude"));
    watcher.register_subagent(&t2.thread_id, running_snap("sa-other", "Other"));

    // 1. reset_thread_session clears t1 subagents and emits SubagentRemoved, preserving t2.
    engine
        .reset_thread_session(&t1.thread_id)
        .await
        .expect("reset_thread_session");

    let mut reset_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        reset_events.push(ev);
    }
    assert!(reset_events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentRemoved { thread_id, subagent_id }
            if thread_id == &t1.thread_id && subagent_id == "sa-obs-1"
    )));
    assert!(reset_events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentRemoved { thread_id, subagent_id }
            if thread_id == &t1.thread_id && subagent_id == "sa-l1-1"
    )));
    assert!(!reset_events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentRemoved { thread_id, .. } if thread_id == &t2.thread_id
    )));
    let list_after_reset = engine.list_subagents().await.expect("list_subagents");
    assert!(!list_after_reset.contains_key(&t1.thread_id));
    assert_eq!(
        list_after_reset.get(&t2.thread_id).map(Vec::len),
        Some(1)
    );

    // 2. switch_thread_provider clears newly registered subagents on t1.
    watcher.register_subagent(&t1.thread_id, running_snap("sa-obs-2", "Watcher2"));
    engine
        .switch_thread_provider(&t1.thread_id, "prov-b")
        .await
        .expect("switch_thread_provider");
    let mut switch_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        switch_events.push(ev);
    }
    assert!(switch_events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentRemoved { thread_id, subagent_id }
            if thread_id == &t1.thread_id && subagent_id == "sa-obs-2"
    )));
    assert!(!engine
        .list_subagents()
        .await
        .unwrap()
        .contains_key(&t1.thread_id));

    // 3. resume_agent_session error path after clear_thread_subagents still clears stale subagents.
    watcher.register_subagent(&t1.thread_id, running_snap("sa-obs-3", "Watcher3"));
    let _ = engine
        .resume_agent_session(&t1.thread_id, "sess-resumed", None, None)
        .await;
    let mut resume_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        resume_events.push(ev);
    }
    assert!(resume_events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentRemoved { thread_id, subagent_id }
            if thread_id == &t1.thread_id && subagent_id == "sa-obs-3"
    )));
}

#[tokio::test]
async fn guard_4_engine_idle_and_cancel_turn_reconcile_running_subagents() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let brain = temp.path().join("brain");
    let child_log = brain.join("c-stale/.system_generated/logs/transcript.jsonl");
    std::fs::create_dir_all(child_log.parent().unwrap()).unwrap();
    std::fs::write(
        &child_log,
        format!("{}\n", json!({"step_index": 1, "thinking": "stuck"})),
    )
    .unwrap();

    let watcher = SubagentWatcher::with_timings_unattached(
        brain,
        Duration::from_secs(60),
        Duration::from_millis(50),
    );
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.subagent_observer = Arc::clone(&watcher) as Arc<dyn SubagentObserverPort>;
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    engine.set_subagent_stale_quiet_threshold(Duration::from_millis(25));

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
        "s-g4".into(),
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

    // Launch invoke_subagent in current turn and link it to stale child log
    ev_tx
        .send(DriverEvent::ToolCall {
            session_id: "s-g4".into(),
            tool_call_id: "sa-stale-idle".into(),
            name: "invoke_subagent".into(),
            title: "StaleWorker".into(),
            args: json!({"Role": "StaleWorker", "TypeName": "research"}),
            status: "pending".into(),
            kind: None,
            claude_tool_name: None,
            raw_input: None,
            parent_tool_use_id: None,
        })
        .unwrap();
    ev_tx
        .send(DriverEvent::ToolCallUpdate {
            session_id: "s-g4".into(),
            tool_call_id: "sa-stale-idle".into(),
            name: "invoke_subagent".into(),
            title: None,
            status: "completed".into(),
            output: "Created the following subagent:\n{\"conversationId\":\"c-stale\"}".into(),
            kind: None,
            claude_tool_name: None,
            raw_input: None,
            parent_tool_use_id: None,
        })
        .unwrap();

    // Wait past 25ms quiet threshold before PromptCompleted triggers parent idle reconciliation.
    tokio::time::sleep(Duration::from_millis(45)).await;
    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "s-g4".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        })
        .unwrap();
    done_rx.await.unwrap().expect("turn complete");

    let mut idle_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        idle_events.push(ev);
    }
    assert!(idle_events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentUpdated { thread_id, subagent }
            if thread_id == &main.thread_id
                && subagent.id == "sa-stale-idle"
                && subagent.status == SubagentStatus::Failed
                && subagent.activity.as_deref() == Some("stale · parent idle")
    )));

    // Now register an active subagent and cancel_turn -> immediately reconciled as cancelled.
    watcher.set_stale_quiet_threshold(Duration::from_secs(60));
    watcher.register_subagent(&main.thread_id, running_snap("sa-cancel", "Cancelling"));
    engine
        .cancel_turn(&main.thread_id)
        .await
        .expect("cancel_turn");

    let mut cancel_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        cancel_events.push(ev);
    }
    assert!(cancel_events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentUpdated { thread_id, subagent }
            if thread_id == &main.thread_id
                && subagent.id == "sa-cancel"
                && subagent.status == SubagentStatus::Failed
                && subagent.activity.as_deref() == Some("cancelled")
    )));

    // Rich transcript vs layer1 synthesized transcript check via InProcessEngine
    let rich = engine
        .subagent_transcript(&main.thread_id, "sa-stale-idle")
        .await
        .expect("subagent_transcript")
        .expect("rich transcript");
    assert!(rich.has_rich_log);
    assert_eq!(rich.entries[0].kind, SubagentTranscriptEntryKind::Thought);

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn guard_4_cancelled_layer1_subagent_not_resurrected_on_followup_turn() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.subagent_observer = Arc::new(NoopSubagentObserver);
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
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
        "s-claude-cancel".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    let (done_tx1, done_rx1) = oneshot::channel();
    let (ack_tx1, ack_rx1) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::StartSolicited {
            user_node_id: leaf,
            done_tx: done_tx1,
            ack_tx: ack_tx1,
        })
        .unwrap();
    ack_rx1.await.unwrap();

    // Launch ClaudeAgent subagent on turn 1
    ev_tx
        .send(DriverEvent::ToolCall {
            session_id: "s-claude-cancel".into(),
            tool_call_id: "sa-claude-1".into(),
            name: "Task".into(),
            title: "ExploreCancelled".into(),
            args: json!({"subagent_type": "Explore", "description": "ExploreCancelled"}),
            status: "pending".into(),
            kind: None,
            claude_tool_name: Some("Agent".into()),
            raw_input: None,
            parent_tool_use_id: None,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;

    // Cancel mid-turn -> layer1 marks sa-claude-1 Failed("cancelled")
    engine
        .cancel_turn(&main.thread_id)
        .await
        .expect("cancel_turn");
    assert_eq!(
        engine
            .runtime
            .layer1_subagent_status(&main.thread_id, "sa-claude-1"),
        Some(SubagentStatus::Failed)
    );

    // Finish turn 1 with cancelled PromptCompleted (leaves sa-claude-1 in tracker because launched on current turn)
    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "s-claude-cancel".into(),
            stop_reason: "cancelled".into(),
            usage: None,
        })
        .unwrap();
    done_rx1.await.unwrap().expect("turn 1 done");
    while rx.try_recv().is_ok() {}

    // Turn 2 completes -> must NOT overwrite cancelled layer1 subagent back to Completed("done")
    let (done_tx2, done_rx2) = oneshot::channel();
    let (ack_tx2, ack_rx2) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::StartSolicited {
            user_node_id: leaf,
            done_tx: done_tx2,
            ack_tx: ack_tx2,
        })
        .unwrap();
    ack_rx2.await.unwrap();
    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "s-claude-cancel".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        })
        .unwrap();
    done_rx2.await.unwrap().expect("turn 2 done");

    assert_eq!(
        engine
            .runtime
            .layer1_subagent_status(&main.thread_id, "sa-claude-1"),
        None,
        "StartSolicited must prune cancelled terminal subagent"
    );
    let mut turn2_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        turn2_events.push(ev);
    }
    assert!(turn2_events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentRemoved { thread_id, subagent_id }
            if thread_id == &main.thread_id && subagent_id == "sa-claude-1"
    )));
    assert!(
        !turn2_events.iter().any(|e| matches!(
            e,
            TuiEngineEvent::SubagentUpdated { subagent, .. }
                if subagent.id == "sa-claude-1" && subagent.status == SubagentStatus::Completed
        )),
        "cancelled layer1 subagent was resurrected to Completed on turn 2: {turn2_events:?}"
    );

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn start_solicited_prunes_terminal_subagents_and_preserves_running() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let brain = temp.path().join("brain");
    let watcher = SubagentWatcher::unattached(brain);
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.subagent_observer = Arc::clone(&watcher) as Arc<dyn SubagentObserverPort>;
    let engine = Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"));
    let main = engine.ensure_main_thread().await.expect("main");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let mut rx = engine.subscribe_tui_events();

    watcher.register_subagent(&main.thread_id, running_snap("sa-obs-done", "ObsDone"));
    watcher.mark_terminal(
        &main.thread_id,
        "sa-obs-done",
        SubagentStatus::Completed,
        Some("done".into()),
    );
    watcher.register_subagent(&main.thread_id, running_snap("sa-obs-run", "ObsRun"));
    engine.runtime.record_layer1_subagent(
        &main.thread_id,
        SubagentSnapshot {
            id: "sa-l1-fail".into(),
            role: "L1Fail".into(),
            agent_type: "research".into(),
            model: None,
            activity: Some("failed".into()),
            status: SubagentStatus::Failed,
            started_at_ms: 1000,
            completed_at_ms: Some(1100),
        },
    );
    engine
        .runtime
        .record_layer1_subagent(&main.thread_id, running_snap("sa-l1-run", "L1Run"));

    let driver = dummy_driver().await;
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-prune".to_string(),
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

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentRemoved { thread_id, subagent_id }
            if thread_id == &main.thread_id && subagent_id == "sa-obs-done"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentRemoved { thread_id, subagent_id }
            if thread_id == &main.thread_id && subagent_id == "sa-l1-fail"
    )));
    assert!(!events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentRemoved { subagent_id, .. }
            if subagent_id == "sa-obs-run" || subagent_id == "sa-l1-run"
    )));

    let listed = engine.list_subagents().await.expect("list_subagents");
    let remaining_ids: Vec<&str> = listed
        .get(&main.thread_id)
        .map(|v| v.iter().map(|s| s.id.as_str()).collect())
        .unwrap_or_default();
    assert!(remaining_ids.contains(&"sa-obs-run"));
    assert!(remaining_ids.contains(&"sa-l1-run"));
    assert!(!remaining_ids.contains(&"sa-obs-done"));
    assert!(!remaining_ids.contains(&"sa-l1-fail"));

    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "s-prune".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        })
        .unwrap();
    done_rx.await.unwrap().expect("turn done");
    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn sweep_idle_and_expired_subagents_evicts_expired_ttl_and_reconciles_idle_parent() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let brain = temp.path().join("brain");
    let watcher = SubagentWatcher::unattached(brain);
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.subagent_observer = Arc::clone(&watcher) as Arc<dyn SubagentObserverPort>;
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    engine.set_subagent_stale_quiet_threshold(Duration::from_millis(10));
    engine.set_subagent_terminal_ttls(Duration::from_millis(20), Duration::from_millis(20));

    let t1 = engine.ensure_main_thread().await.expect("t1");
    let t2 = engine.create_root_thread(Some("Busy")).await.expect("t2");
    let mut rx = engine.subscribe_tui_events();

    watcher.register_subagent(&t1.thread_id, running_snap("sa-exp-done", "ExpDone"));
    watcher.mark_terminal(
        &t1.thread_id,
        "sa-exp-done",
        SubagentStatus::Completed,
        Some("done".into()),
    );
    engine.runtime.record_layer1_subagent(
        &t1.thread_id,
        SubagentSnapshot {
            id: "sa-exp-stale".into(),
            role: "ExpStale".into(),
            agent_type: "research".into(),
            model: None,
            activity: Some("stale · parent idle".into()),
            status: SubagentStatus::Failed,
            started_at_ms: 1000,
            completed_at_ms: Some(1000),
        },
    );
    engine
        .runtime
        .record_layer1_subagent(&t1.thread_id, running_snap("sa-idle-run", "IdleRun"));
    engine
        .runtime
        .record_layer1_subagent(&t2.thread_id, running_snap("sa-busy-run", "BusyRun"));

    tokio::time::sleep(Duration::from_millis(45)).await;
    let busy = std::collections::HashSet::from([t2.thread_id.clone()]);
    engine.runtime.sweep_idle_and_expired_subagents(&busy);

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentRemoved { thread_id, subagent_id }
            if thread_id == &t1.thread_id && subagent_id == "sa-exp-done"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentRemoved { thread_id, subagent_id }
            if thread_id == &t1.thread_id && subagent_id == "sa-exp-stale"
    )));
    assert_eq!(
        engine.runtime.layer1_subagent_status(&t1.thread_id, "sa-idle-run"),
        Some(SubagentStatus::Failed)
    );
    assert_eq!(
        engine.runtime.layer1_subagent_status(&t2.thread_id, "sa-busy-run"),
        Some(SubagentStatus::Running)
    );
}

#[tokio::test]
async fn in_process_dismiss_subagent_and_dismiss_terminal_subagents() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let brain = temp.path().join("brain");
    let watcher = SubagentWatcher::unattached(brain);
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.subagent_observer = Arc::clone(&watcher) as Arc<dyn SubagentObserverPort>;
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    let main = engine.ensure_main_thread().await.expect("main");
    let mut rx = engine.subscribe_tui_events();

    watcher.register_subagent(&main.thread_id, running_snap("sa-run", "Run"));
    watcher.register_subagent(&main.thread_id, running_snap("sa-done", "Done"));
    watcher.mark_terminal(
        &main.thread_id,
        "sa-done",
        SubagentStatus::Completed,
        Some("done".into()),
    );
    engine.runtime.record_layer1_subagent(
        &main.thread_id,
        SubagentSnapshot {
            id: "sa-fail".into(),
            role: "Fail".into(),
            agent_type: "research".into(),
            model: None,
            activity: Some("failed".into()),
            status: SubagentStatus::Failed,
            started_at_ms: 1000,
            completed_at_ms: Some(1100),
        },
    );

    assert!(!engine
        .dismiss_subagent(&main.thread_id, "sa-run")
        .await
        .expect("dismiss running"));
    assert!(engine
        .dismiss_subagent(&main.thread_id, "sa-done")
        .await
        .expect("dismiss completed"));
    assert_eq!(
        engine
            .dismiss_terminal_subagents(&main.thread_id)
            .await
            .expect("dismiss terminal"),
        1
    );

    let listed = engine.list_subagents().await.expect("list");
    let ids: Vec<&str> = listed
        .get(&main.thread_id)
        .map(|v| v.iter().map(|s| s.id.as_str()).collect())
        .unwrap_or_default();
    assert_eq!(ids, vec!["sa-run"]);

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentRemoved { thread_id, subagent_id }
            if thread_id == &main.thread_id && subagent_id == "sa-done"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentRemoved { thread_id, subagent_id }
            if thread_id == &main.thread_id && subagent_id == "sa-fail"
    )));
    assert!(!events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentRemoved { subagent_id, .. } if subagent_id == "sa-run"
    )));
}
