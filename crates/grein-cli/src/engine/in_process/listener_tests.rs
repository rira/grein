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
    for i in 0..200 {
        ev_tx
            .send(DriverEvent::StreamChunk {
                session_id: "s-flood".into(),
                text: format!("flood-{i} "),
                parent_tool_use_id: None,
            })
            .expect("enqueue flood event");
    }
    let (reply_tx, reply_rx) = oneshot::channel();
    cmd_tx
        .send(SessionListenerCmd::PrepareSolicited { reply_tx })
        .expect("enqueue cmd");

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

    let _prepared_leaf = reply_rx.await.expect("prepare reply");
    let mut chunks_before_prepare = 0usize;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, EngineStreamEvent::StreamChunk { .. }) {
            chunks_before_prepare += 1;
        }
    }
    assert!(
        chunks_before_prepare >= MAX_CONSECUTIVE_EVENTS_BEFORE_CMD && chunks_before_prepare < 200,
        "cmd_rx must be serviced before all 200 flooded events drain (saw {chunks_before_prepare})"
    );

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
