use std::sync::Arc;
use std::time::Duration;

use grein_acp::DriverEvent;
use grein_core::model::{NodeId, ThreadId};
use grein_core::port::dto::{
    SubagentSnapshot, SubagentStatus, SubagentTranscriptEntryKind, TuiEngineEvent,
};
use grein_core::storage::sqlite::SqliteStorage;
use serde_json::json;
use tokio::sync::mpsc;

use super::super::ports::{AgentTurnPort, ThreadUseCasePort};
use super::super::types::parse_typed_id;
use super::listener::spawn_session_listener;
use super::tests_subagent_guards::{begin_solicited, dummy_driver, prompt_completed, running_snap};
use super::{EngineDependencies, InProcessEngine};
use crate::subagent_watch::{SubagentObserverPort, SubagentWatcher};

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
        engine
            .runtime
            .layer1_subagent_status(&t1.thread_id, "sa-idle-run"),
        Some(SubagentStatus::Failed)
    );
    assert_eq!(
        engine
            .runtime
            .layer1_subagent_status(&t2.thread_id, "sa-busy-run"),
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

#[tokio::test]
async fn observer_completed_subagent_pruned_on_start_solicited_and_not_resurrected() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let watcher = SubagentWatcher::unattached(temp.path().join("brain"));
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.subagent_observer = Arc::clone(&watcher) as Arc<dyn SubagentObserverPort>;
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
        "s-obs-no-resurrect".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    let done_rx1 = begin_solicited(&cmd_tx, leaf).await;
    ev_tx
        .send(DriverEvent::ToolCall {
            session_id: "s-obs-no-resurrect".into(),
            tool_call_id: "sa-obs-term".into(),
            name: "invoke_subagent".into(),
            title: "ObsWorker".into(),
            args: json!({"Role": "ObsWorker", "TypeName": "research"}),
            status: "pending".into(),
            kind: None,
            claude_tool_name: None,
            raw_input: None,
            parent_tool_use_id: None,
        })
        .unwrap();
    ev_tx
        .send(prompt_completed("s-obs-no-resurrect", "end_turn"))
        .unwrap();
    done_rx1.await.unwrap().expect("turn 1 done");
    assert_eq!(
        engine
            .runtime
            .layer1_subagent_status(&main.thread_id, "sa-obs-term"),
        Some(SubagentStatus::Running)
    );

    // Observer finishes terminal while layer1_subagents copy is still Running.
    watcher.mark_terminal(
        &main.thread_id,
        "sa-obs-term",
        SubagentStatus::Failed,
        Some("errored".into()),
    );
    while rx.try_recv().is_ok() {}

    let done_rx2 = begin_solicited(&cmd_tx, leaf).await;
    ev_tx
        .send(prompt_completed("s-obs-no-resurrect", "end_turn"))
        .unwrap();
    done_rx2.await.unwrap().expect("turn 2 done");

    assert_eq!(
        engine
            .runtime
            .layer1_subagent_status(&main.thread_id, "sa-obs-term"),
        None
    );
    assert_eq!(
        watcher.subagent_status(&main.thread_id, "sa-obs-term"),
        None
    );
    let mut turn2_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        turn2_events.push(ev);
    }
    assert!(turn2_events.iter().any(|e| matches!(
        e,
        TuiEngineEvent::SubagentRemoved { thread_id, subagent_id }
            if thread_id == &main.thread_id && subagent_id == "sa-obs-term"
    )));
    assert!(
        !turn2_events.iter().any(|e| matches!(
            e,
            TuiEngineEvent::SubagentUpdated { subagent, .. } if subagent.id == "sa-obs-term"
        )),
        "observer-terminal subagent must not be resurrected on turn 2: {turn2_events:?}"
    );

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn reconcile_parent_idle_false_preserves_fresh_observer_managed_subagent_in_layer1() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let brain = temp.path().join("brain");
    let child_log = brain.join("c-fresh/.system_generated/logs/transcript.jsonl");
    std::fs::create_dir_all(child_log.parent().unwrap()).unwrap();
    std::fs::write(&child_log, "{\"step_index\":1}\n").unwrap();

    let watcher = SubagentWatcher::unattached(brain);
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.subagent_observer = Arc::clone(&watcher) as Arc<dyn SubagentObserverPort>;
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    engine.set_subagent_stale_quiet_threshold(Duration::from_millis(250));
    let main = engine.ensure_main_thread().await.expect("main");

    let obs_snap = running_snap("sa-fresh-obs", "FreshObs");
    engine
        .runtime
        .record_layer1_subagent(&main.thread_id, obs_snap.clone());
    watcher.register_subagent(&main.thread_id, obs_snap);
    watcher.ingest_tool_output(
        &main.thread_id,
        "sa-fresh-obs",
        "Created the following subagent:\n{\"conversationId\":\"c-fresh\"}",
    );
    engine
        .runtime
        .record_layer1_subagent(&main.thread_id, running_snap("sa-l1-only", "L1Only"));

    tokio::time::sleep(Duration::from_millis(300)).await;
    std::fs::write(&child_log, "{\"step_index\":1}\n{\"step_index\":2}\n").unwrap();

    engine.runtime.reconcile_parent_idle(&main.thread_id, false);
    assert_eq!(
        watcher.subagent_status(&main.thread_id, "sa-fresh-obs"),
        Some(SubagentStatus::Running)
    );
    assert_eq!(
        engine
            .runtime
            .layer1_subagent_status(&main.thread_id, "sa-fresh-obs"),
        Some(SubagentStatus::Running),
        "active observer-managed subagent must not be flipped stale in layer1_subagents"
    );
    assert_eq!(
        engine
            .runtime
            .layer1_subagent_status(&main.thread_id, "sa-l1-only"),
        Some(SubagentStatus::Failed),
        "layer1-only subagent must still reconcile stale"
    );

    engine.runtime.reconcile_parent_idle(&main.thread_id, true);
    assert_eq!(
        watcher.subagent_status(&main.thread_id, "sa-fresh-obs"),
        Some(SubagentStatus::Failed)
    );
    assert_eq!(
        engine
            .runtime
            .layer1_subagent_status(&main.thread_id, "sa-fresh-obs"),
        Some(SubagentStatus::Failed)
    );
}

#[tokio::test]
async fn fail_active_subagents_and_cancel_do_not_overwrite_completed_background_claude_subagent() {
    let temp = tempfile::tempdir().expect("tempdir");
    let observer =
        crate::subagent_watch::ClaudeSubagentObserver::unattached(temp.path().join("projects"));
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.subagent_observer = observer.clone();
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
        "s-bg-done".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    let done_rx = begin_solicited(&cmd_tx, leaf).await;
    ev_tx
        .send(DriverEvent::ToolCall {
            session_id: "s-bg-done".into(),
            tool_call_id: "sa-bg-done".into(),
            name: "Agent".into(),
            title: "BgWorker".into(),
            args: json!({"prompt": "Run background check", "run_in_background": true}),
            status: "pending".into(),
            kind: None,
            claude_tool_name: Some("Agent".into()),
            raw_input: None,
            parent_tool_use_id: None,
        })
        .unwrap();
    ev_tx
        .send(DriverEvent::ToolCallUpdate {
            session_id: "s-bg-done".into(),
            tool_call_id: "sa-bg-done".into(),
            name: "Agent".into(),
            title: None,
            status: "completed".into(),
            output: "agentId: bg42".into(),
            kind: None,
            claude_tool_name: Some("Agent".into()),
            raw_input: None,
            parent_tool_use_id: None,
        })
        .unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        while observer.subagent_status(&main.thread_id, "sa-bg-done")
            != Some(SubagentStatus::Running)
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("background subagent registered");

    observer.mark_terminal(
        &main.thread_id,
        "sa-bg-done",
        SubagentStatus::Completed,
        Some("done".into()),
    );
    while rx.try_recv().is_ok() {}

    ev_tx
        .send(prompt_completed("s-bg-done", "cancelled"))
        .unwrap();
    done_rx.await.unwrap().expect("turn cancelled cleanly");

    assert_eq!(
        observer.subagent_status(&main.thread_id, "sa-bg-done"),
        Some(SubagentStatus::Completed)
    );
    assert_eq!(
        engine
            .runtime
            .layer1_subagent_status(&main.thread_id, "sa-bg-done"),
        Some(SubagentStatus::Completed)
    );
    let transcript = engine
        .subagent_transcript(&main.thread_id, "sa-bg-done")
        .await
        .expect("subagent_transcript")
        .expect("transcript present");
    assert!(
        !transcript
            .entries
            .iter()
            .any(|e| e.kind == SubagentTranscriptEntryKind::Error),
        "must not append spurious Error transcript entry: {:?}",
        transcript.entries
    );
    let mut cancel_events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        cancel_events.push(ev);
    }
    assert!(
        !cancel_events.iter().any(|e| matches!(
            e,
            TuiEngineEvent::SubagentUpdated { subagent, .. }
                if subagent.id == "sa-bg-done" && subagent.status == SubagentStatus::Failed
        )),
        "must not emit Failed update for completed background subagent: {cancel_events:?}"
    );

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
    observer.shutdown();
    let _ = driver.shutdown().await;
}
