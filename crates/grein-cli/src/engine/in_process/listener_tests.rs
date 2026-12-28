use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::DriverEvent;
use grein_core::model::{NodeId, ThreadId};
use grein_core::port::dto::EngineStreamEvent;
use grein_core::storage::sqlite::SqliteStorage;
use grein_workspace::allocator::WorkspaceError;
use grein_workspace::port::{
    AllocatedWorktree, CapturedSnapshot, SnapshotDiffOutput, SnapshotHandle, SnapshotRestoreStats,
    WorkspaceSnapshotPort,
};
use serde_json::json;
use tokio::sync::{mpsc, oneshot};

use super::super::super::ports::ThreadUseCasePort;
use super::super::super::types::parse_typed_id;
use super::super::tests_listener::dummy_driver;
use super::super::{EngineDependencies, InProcessEngine, SessionListenerCmd};
use super::{spawn_session_listener, MAX_CONSECUTIVE_EVENTS_BEFORE_CMD};

struct CountingSnapshotPort {
    captures: Arc<AtomicUsize>,
}

#[async_trait]
impl WorkspaceSnapshotPort for CountingSnapshotPort {
    async fn capture_snapshot(
        &self,
        _worktree_dir: &Path,
        snapshot_id: &str,
    ) -> Result<CapturedSnapshot, WorkspaceError> {
        self.captures.fetch_add(1, Ordering::SeqCst);
        Ok(CapturedSnapshot {
            handle: SnapshotHandle {
                snapshot_id: snapshot_id.to_string(),
                backend_is_git: true,
                git_ref: None,
                commit_oid: None,
                tree_oid: None,
                shadow_path: None,
            },
            base_head_oid: None,
            base_branch: None,
            files_changed: 0,
            insertions: 0,
            deletions: 0,
        })
    }

    async fn restore_snapshot_in_place(
        &self,
        _worktree_dir: &Path,
        _handle: &SnapshotHandle,
    ) -> Result<SnapshotRestoreStats, WorkspaceError> {
        unreachable!()
    }

    async fn fork_worktree_from_snapshot(
        &self,
        _primary_root: &Path,
        _handle: &SnapshotHandle,
        _slug: &str,
        _branch_name: &str,
    ) -> Result<AllocatedWorktree, WorkspaceError> {
        unreachable!()
    }

    async fn diff_snapshots(
        &self,
        _worktree_dir: &Path,
        _from: &SnapshotHandle,
        _to: Option<&SnapshotHandle>,
        _max_lines: usize,
    ) -> Result<SnapshotDiffOutput, WorkspaceError> {
        unreachable!()
    }

    async fn delete_snapshot(
        &self,
        _primary_root: &Path,
        _handle: &SnapshotHandle,
    ) -> Result<(), WorkspaceError> {
        Ok(())
    }
}

async fn wait_for_title_barrier(
    rx: &mut mpsc::Receiver<EngineStreamEvent>,
    expected_thread_id: &str,
    expected_title: &str,
) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(ev) = rx.recv().await {
            if matches!(
                ev,
                EngineStreamEvent::ThreadTitleUpdated { ref thread_id, ref title }
                    if thread_id == expected_thread_id && title == expected_title
            ) {
                return;
            }
        }
        panic!("event stream closed before title barrier {expected_title}");
    })
    .await
    .expect("title barrier timed out");
}

#[tokio::test]
async fn test_listener_bounds_event_drain_before_servicing_cmd_rx() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;
    let mut rx = engine.runtime.event_bus.subscribe();

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (done_tx, done_rx) = oneshot::channel();
    let (start_ack_tx, start_ack_rx) = oneshot::channel();
    let (abort_ack_tx, abort_ack_rx) = oneshot::channel();

    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-flood".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    cmd_tx
        .send(SessionListenerCmd::StartSolicited {
            user_node_id: leaf,
            done_tx,
            ack_tx: start_ack_tx,
        })
        .expect("enqueue start");
    start_ack_rx.await.expect("start ack");

    ev_tx
        .send(DriverEvent::ToolCall {
            session_id: "s-flood".into(),
            tool_call_id: "tc-abort-marker".into(),
            name: "bash".into(),
            title: "Run marker".into(),
            args: json!({"command": "echo ok"}),
            kind: Some("execute".into()),
            claude_tool_name: Some("Bash".into()),
            status: "in_progress".into(),
            raw_input: None,
            parent_tool_use_id: None,
        })
        .expect("enqueue tool marker");
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(ev) = rx.recv().await {
            if matches!(
                ev,
                EngineStreamEvent::ToolActivityUpdated {
                    tool_name: Some(_),
                    ..
                }
            ) {
                return;
            }
        }
        panic!("event stream closed before tool activity marker");
    })
    .await
    .expect("tool activity marker timed out");

    for i in 0..200 {
        ev_tx
            .send(DriverEvent::StreamChunk {
                session_id: "s-flood".into(),
                text: format!("flood-{i} "),
                parent_tool_use_id: None,
            })
            .expect("enqueue flood event");
    }
    cmd_tx
        .send(SessionListenerCmd::AbortSolicited {
            ack_tx: abort_ack_tx,
        })
        .expect("enqueue abort");

    let already_emitted = abort_ack_rx.await.expect("abort ack");
    assert!(!already_emitted);
    assert!(done_rx.await.is_err(), "aborted turn must drop done_tx");

    let mut chunks_before_abort = 0usize;
    let mut saw_abort_tool_clear = false;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            EngineStreamEvent::StreamChunk { .. } => chunks_before_abort += 1,
            EngineStreamEvent::ToolActivityUpdated {
                tool_name: None, ..
            } => {
                saw_abort_tool_clear = true;
                break;
            }
            _ => {}
        }
    }
    assert!(
        saw_abort_tool_clear,
        "abort must emit ToolActivityUpdated(None)"
    );
    assert!(
        chunks_before_abort <= MAX_CONSECUTIVE_EVENTS_BEFORE_CMD,
        "abort must preempt flooded events after at most {MAX_CONSECUTIVE_EVENTS_BEFORE_CMD} chunks (saw {chunks_before_abort})"
    );

    drop(ev_tx);
    drop(cmd_tx);
    h.await.expect("listener exit");
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn test_listener_child_tool_call_skips_pre_tool_snapshot() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("sqlite"));
    let captures = Arc::new(AtomicUsize::new(0));
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.worktree_snapshot = Some(Arc::new(CountingSnapshotPort {
        captures: Arc::clone(&captures),
    }));
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;
    let mut tui_rx = engine.subscribe_tui_events();

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-snap".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    ev_tx
        .send(DriverEvent::ToolCall {
            session_id: "s-snap".into(),
            tool_call_id: "tc-child".into(),
            name: "write_file".into(),
            title: "Write child".into(),
            args: json!({"path": "child.txt", "content": "x"}),
            status: "pending".into(),
            kind: Some("write".into()),
            claude_tool_name: None,
            raw_input: None,
            parent_tool_use_id: Some("parent-sa".into()),
        })
        .expect("send child tool call");
    ev_tx
        .send(DriverEvent::SessionInfoUpdate {
            session_id: "s-snap".into(),
            title: "after-child".into(),
        })
        .expect("send child barrier");
    wait_for_title_barrier(&mut tui_rx, &main.thread_id, "after-child").await;
    assert_eq!(
        captures.load(Ordering::SeqCst),
        0,
        "child tool call must skip pre-tool snapshot"
    );

    ev_tx
        .send(DriverEvent::ToolCall {
            session_id: "s-snap".into(),
            tool_call_id: "tc-root".into(),
            name: "write_file".into(),
            title: "Write root".into(),
            args: json!({"path": "root.txt", "content": "y"}),
            status: "pending".into(),
            kind: Some("write".into()),
            claude_tool_name: None,
            raw_input: None,
            parent_tool_use_id: None,
        })
        .expect("send root tool call");
    ev_tx
        .send(DriverEvent::SessionInfoUpdate {
            session_id: "s-snap".into(),
            title: "after-root".into(),
        })
        .expect("send root barrier");
    wait_for_title_barrier(&mut tui_rx, &main.thread_id, "after-root").await;
    assert_eq!(
        captures.load(Ordering::SeqCst),
        1,
        "root tool call must capture pre-tool snapshot"
    );

    drop(cmd_tx);
    h.await.expect("listener exit");
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn test_cmd_disconnect_with_live_ev_tx_in_unsolicited_persists_and_closes() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;
    let mut rx = engine.runtime.event_bus.subscribe();

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-disc".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    ev_tx
        .send(DriverEvent::StreamChunk {
            session_id: "s-disc".into(),
            text: "unsolicited partial".into(),
            parent_tool_use_id: None,
        })
        .expect("send chunk");
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(ev) = rx.recv().await {
            if matches!(ev, EngineStreamEvent::StreamChunk { .. }) {
                return;
            }
        }
        panic!("closed before chunk");
    })
    .await
    .expect("chunk timeout");

    drop(cmd_tx);
    h.await.expect("listener exit");

    let thread = engine.runtime.storage.get_thread(&tid).unwrap().unwrap();
    let node = engine
        .runtime
        .storage
        .get_node(&thread.active_leaf_id)
        .unwrap()
        .unwrap();
    assert_eq!(node.content, "unsolicited partial");
    drop(ev_tx);
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn test_abort_cancels_deferred_start_solicited_without_zombie_turn() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    for i in 0..100 {
        ev_tx
            .send(DriverEvent::StreamChunk {
                session_id: "s-defer".into(),
                text: format!("d-{i} "),
                parent_tool_use_id: None,
            })
            .expect("send chunk");
    }
    let (done_tx, done_rx) = oneshot::channel();
    let (start_ack_tx, start_ack_rx) = oneshot::channel();
    let (abort_ack_tx, abort_ack_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::StartSolicited {
            user_node_id: leaf,
            done_tx,
            ack_tx: start_ack_tx,
        })
        .expect("send start");
    cmd_tx
        .send(SessionListenerCmd::AbortSolicited {
            ack_tx: abort_ack_tx,
        })
        .expect("send abort");

    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-defer".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    assert!(!abort_ack_rx.await.expect("abort ack"));
    assert!(
        start_ack_rx.await.is_err(),
        "deferred StartSolicited must be cancelled"
    );
    assert!(
        done_rx.await.is_err(),
        "cancelled StartSolicited must drop done_tx"
    );

    drop(ev_tx);
    drop(cmd_tx);
    h.await.expect("listener exit");
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn test_cmd_disconnect_with_over_cap_buffered_events_persists_and_closes() {
    use grein_core::model::ThreadStatus;

    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    for i in 0..80 {
        ev_tx
            .send(DriverEvent::StreamChunk {
                session_id: "s-cap".into(),
                text: format!("c-{i} "),
                parent_tool_use_id: None,
            })
            .expect("send chunk");
    }
    drop(cmd_tx);

    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-cap".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );
    tokio::time::timeout(Duration::from_secs(2), h)
        .await
        .expect("listener exit timeout")
        .expect("listener exit");

    let thread = engine.runtime.storage.get_thread(&tid).unwrap().unwrap();
    assert_eq!(thread.status, ThreadStatus::Idle);
    let node = engine
        .runtime
        .storage
        .get_node(&thread.active_leaf_id)
        .unwrap()
        .unwrap();
    assert!(node.content.contains("c-0 "));
    assert!(node.content.contains("c-63 "));
    let spans = engine
        .runtime
        .span_collector
        .list_spans(&main.thread_id)
        .expect("spans");
    assert!(spans.iter().all(|s| s.phase.is_terminal()));
    drop(ev_tx);
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn test_cancel_solicited_preserves_cancelled_reason_over_abort_reason() {
    use grein_core::port::dto::SubagentStatus;

    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;
    let mut rx = engine.runtime.event_bus.subscribe();

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-cancel-reason".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    let (done_tx, _done_rx) = oneshot::channel();
    let (start_ack_tx, start_ack_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::StartSolicited {
            user_node_id: leaf,
            done_tx,
            ack_tx: start_ack_tx,
        })
        .unwrap();
    start_ack_rx.await.unwrap();

    ev_tx
        .send(DriverEvent::ToolCall {
            session_id: "s-cancel-reason".into(),
            tool_call_id: "sa-cancel".into(),
            name: "invoke_subagent".into(),
            title: "Worker".into(),
            args: json!({"Role": "Worker", "TypeName": "research"}),
            status: "pending".into(),
            kind: None,
            claude_tool_name: None,
            raw_input: None,
            parent_tool_use_id: None,
        })
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(ev) = rx.recv().await {
            if matches!(
                ev,
                EngineStreamEvent::SubagentUpdated { ref subagent, .. }
                    if subagent.id == "sa-cancel" && subagent.status == SubagentStatus::Running
            ) {
                return;
            }
        }
        panic!("closed before subagent running");
    })
    .await
    .expect("subagent running");

    for i in 0..80 {
        ev_tx
            .send(DriverEvent::StreamChunk {
                session_id: "s-cancel-reason".into(),
                text: format!("r-{i} "),
                parent_tool_use_id: None,
            })
            .unwrap();
    }
    let (prep_tx, prep_rx) = oneshot::channel();
    let (cancel_ack_tx, cancel_ack_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::PrepareSolicited { reply_tx: prep_tx })
        .unwrap();
    cmd_tx
        .send(SessionListenerCmd::CancelSolicited {
            ack_tx: cancel_ack_tx,
        })
        .unwrap();

    let already_emitted = tokio::time::timeout(Duration::from_secs(2), cancel_ack_rx)
        .await
        .expect("cancel ack timeout")
        .expect("cancel ack");
    assert!(!already_emitted);
    assert!(
        prep_rx.await.is_err(),
        "deferred PrepareSolicited must be cancelled"
    );

    let failed_activity = tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(ev) = rx.recv().await {
            if let EngineStreamEvent::SubagentUpdated { subagent, .. } = ev {
                if subagent.id == "sa-cancel" && subagent.status == SubagentStatus::Failed {
                    return subagent.activity;
                }
            }
        }
        panic!("closed before failed subagent");
    })
    .await
    .expect("failed subagent event");
    assert_eq!(failed_activity.as_deref(), Some("cancelled"));

    drop(ev_tx);
    drop(cmd_tx);
    h.await.expect("listener exit");
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn test_deferred_sync_leaf_preserves_fifo_and_bounded_drain_does_not_starve_turn() {
    use grein_core::model::{AuthorRole, ConversationNode};

    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let custom_node = ConversationNode::new(
        NodeId::new(),
        Some(leaf),
        AuthorRole::User,
        "custom leaf".into(),
    );
    let custom_leaf = custom_node.id;
    engine
        .runtime
        .storage
        .insert_node(&custom_node)
        .expect("insert custom leaf");
    let driver = dummy_driver().await;

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    for i in 0..200 {
        ev_tx
            .send(DriverEvent::StreamChunk {
                session_id: "s-fifo".into(),
                text: format!("f-{i} "),
                parent_tool_use_id: None,
            })
            .unwrap();
    }
    let (done_tx, done_rx) = oneshot::channel();
    let (start_ack_tx, start_ack_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::StartSolicited {
            user_node_id: leaf,
            done_tx,
            ack_tx: start_ack_tx,
        })
        .unwrap();
    cmd_tx
        .send(SessionListenerCmd::SyncLeaf(custom_leaf))
        .unwrap();

    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-fifo".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    tokio::time::timeout(Duration::from_secs(2), start_ack_rx)
        .await
        .expect("StartSolicited must not starve behind 200 chunks")
        .expect("start ack");

    ev_tx
        .send(DriverEvent::PromptCompleted {
            session_id: "s-fifo".into(),
            stop_reason: "end_turn".into(),
            usage: None,
        })
        .unwrap();
    let persisted_leaf = tokio::time::timeout(Duration::from_secs(2), done_rx)
        .await
        .expect("done_rx timeout")
        .expect("done_rx")
        .expect("solicited result");
    drop(ev_tx);
    drop(cmd_tx);
    h.await.expect("listener exit");

    let node = engine
        .runtime
        .storage
        .get_node(&persisted_leaf)
        .unwrap()
        .unwrap();
    assert_eq!(
        node.parent_id,
        Some(custom_leaf),
        "SyncLeaf must run after StartSolicited in FIFO order"
    );
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn test_cmd_disconnect_while_deferred_cmds_pending_drops_channels_and_closes() {
    let engine = InProcessEngine::in_memory().expect("in_memory");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    for i in 0..100 {
        ev_tx
            .send(DriverEvent::StreamChunk {
                session_id: "s-disc-def".into(),
                text: format!("x-{i} "),
                parent_tool_use_id: None,
            })
            .unwrap();
    }
    let (prep_tx, prep_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::PrepareSolicited { reply_tx: prep_tx })
        .unwrap();
    drop(cmd_tx);

    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-disc-def".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    tokio::time::timeout(Duration::from_secs(2), h)
        .await
        .expect("listener exit timeout")
        .expect("listener exit");
    assert!(prep_rx.await.is_err());
    drop(ev_tx);
    let _ = driver.shutdown().await;
}
