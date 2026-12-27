use std::sync::Arc;
use std::time::Duration;

use grein_acp::{
    AcpPermissionOption, AcpSpawnConfig, AgentDriver, AgentDriverFactory, DriverEvent,
    StdioAgentDriverFactory,
};
use grein_core::model::{NodeId, ThreadId, ThreadStatus};
use grein_core::port::dto::TuiEngineEvent;
use grein_core::storage::sqlite::SqliteStorage;
use grein_tui::engine_port::TuiEnginePort;
use serde_json::json;
use tokio::sync::{mpsc, Notify};
use tokio::time::timeout;

use super::super::ports::{AgentTurnPort, ThreadUseCasePort};
use super::super::types::{parse_typed_id, PermissionDecisionPayload};
use super::listener::spawn_session_listener;
use super::{EngineDependencies, InProcessEngine};
use crate::bootstrap::adapter::{EngineClientPort, InitialSessionMode};
use crate::subagent_watch::{SubagentObserverPort, SubagentWatcher};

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

async fn dummy_driver() -> Arc<dyn AgentDriver> {
    let factory = StdioAgentDriverFactory::new();
    let cfg = AcpSpawnConfig::new("sh", ["-c", "cat"]);
    factory.spawn(&cfg).await.expect("spawn cat")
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
        format!(
            "{}\n",
            json!({"step_index": 1, "thinking": "still working"})
        ),
    )
    .unwrap();

    let watcher = SubagentWatcher::with_timings_unattached(
        brain,
        Duration::from_secs(60),
        Duration::from_millis(20),
    );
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
            text: "Running tool...".into(),
            parent_tool_use_id: None,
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
            text: "Delegating...".into(),
            parent_tool_use_id: None,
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

    // 1. Unsolicited ThoughtChunk arms quiet_deadline and finalizes cleanly.
    ev_tx
        .send(DriverEvent::ThoughtChunk {
            session_id: "s-arm-quiet".into(),
            text: "silent thought".into(),
            parent_tool_use_id: None,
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
        .send(tool_call_ev(
            "s-arm-quiet",
            "tc-perm-unsol",
            "run_cmd",
            "Run",
            json!({}),
        ))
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
            if let Some(TuiEngineEvent::PermissionRequested { request_id, .. }) = rx.recv().await {
                return request_id;
            }
        }
    })
    .await
    .expect("PermissionRequested");

    // Wait > quiet_timeout while awaiting permission -> must NOT finalize yet.
    tokio::time::sleep(Duration::from_millis(90)).await;
    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&tid)
            .unwrap()
            .unwrap()
            .status,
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
        engine
            .runtime
            .storage
            .get_thread(&tid)
            .unwrap()
            .unwrap()
            .status,
        ThreadStatus::Idle
    );

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
    let _ = driver.shutdown().await;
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
