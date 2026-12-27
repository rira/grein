use std::sync::Arc;
use std::time::Duration;

use grein_acp::{
    AcpSpawnConfig, AgentDriver, AgentDriverFactory, DriverEvent, StdioAgentDriverFactory,
};
use grein_core::model::{NodeId, ThreadId};
use grein_core::port::dto::SubagentStatus;
use grein_core::storage::sqlite::SqliteStorage;
use serde_json::json;
use tokio::sync::mpsc;

use super::super::ports::ThreadUseCasePort;
use super::super::types::parse_typed_id;
use super::listener::spawn_session_listener;
use super::{EngineDependencies, InProcessEngine};
use crate::subagent_watch::NoopSubagentObserver;

async fn dummy_driver() -> Arc<dyn AgentDriver> {
    let factory = StdioAgentDriverFactory::new();
    let cfg = AcpSpawnConfig::new("sh", ["-c", "cat"]);
    factory.spawn(&cfg).await.expect("spawn cat")
}

#[tokio::test]
async fn late_invoke_subagent_tool_call_update_does_not_resurrect_cancelled_layer1_subagent() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.subagent_observer = Arc::new(NoopSubagentObserver::new());
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;
    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-late-inv".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    ev_tx
        .send(DriverEvent::ToolCall {
            session_id: "s-late-inv".into(),
            tool_call_id: "sa-inv-cancel".into(),
            name: "invoke_subagent".into(),
            title: "CancelMe".into(),
            args: json!({"Role": "CancelMe", "TypeName": "research"}),
            status: "pending".into(),
            kind: None,
            claude_tool_name: None,
            raw_input: None,
            parent_tool_use_id: None,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    engine.runtime.reconcile_parent_idle(&main.thread_id, true);
    assert_eq!(
        engine
            .runtime
            .layer1_subagent_status(&main.thread_id, "sa-inv-cancel"),
        Some(SubagentStatus::Failed)
    );

    ev_tx
        .send(DriverEvent::ToolCallUpdate {
            session_id: "s-late-inv".into(),
            tool_call_id: "sa-inv-cancel".into(),
            name: "invoke_subagent".into(),
            title: None,
            status: "completed".into(),
            output: "late tool completion".into(),
            kind: None,
            claude_tool_name: None,
            raw_input: None,
            parent_tool_use_id: None,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(
        engine
            .runtime
            .layer1_subagent_status(&main.thread_id, "sa-inv-cancel"),
        Some(SubagentStatus::Failed),
        "late InvokeSubagent completion must not resurrect Failed subagent back to Running"
    );

    drop(ev_tx);
    drop(cmd_tx);
    h.await.unwrap();
    let _ = driver.shutdown().await;
}
