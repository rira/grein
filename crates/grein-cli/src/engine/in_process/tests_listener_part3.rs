use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpInitializeResult, AcpPermissionOption, AcpSessionInfo, AgentDriver, AgentDriverError,
    DriverEvent, PermissionDecision, PermissionPolicyPort, PolicyDecision,
    SessionId as AcpSessionId, ThreadId as AcpThreadId, ToolInvocationRequest,
};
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

use super::super::ports::ThreadUseCasePort;
use super::super::types::parse_typed_id;
use super::listener::spawn_session_listener;
use super::listener_meta::PERMISSION_CANCEL_TIMEOUT;
use super::tests_listener::dummy_driver;
use super::{EngineDependencies, InProcessEngine, SessionListenerCmd};

struct SlowSnapshotPort {
    delay: Duration,
}

#[async_trait]
impl WorkspaceSnapshotPort for SlowSnapshotPort {
    async fn capture_snapshot(
        &self,
        _worktree_dir: &Path,
        snapshot_id: &str,
    ) -> Result<CapturedSnapshot, WorkspaceError> {
        tokio::time::sleep(self.delay).await;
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

struct HangingPermissionDriver {
    inner: Arc<dyn AgentDriver>,
}

#[async_trait]
impl AgentDriver for HangingPermissionDriver {
    fn is_running(&self) -> bool {
        self.inner.is_running()
    }

    async fn initialize(&self) -> Result<AcpInitializeResult, AgentDriverError> {
        self.inner.initialize().await
    }

    async fn authenticate(&self, method_id: &str) -> Result<(), AgentDriverError> {
        self.inner.authenticate(method_id).await
    }

    async fn new_session(
        &self,
        cwd: &Path,
        system_prompt_append: Option<&str>,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        self.inner.new_session(cwd, system_prompt_append).await
    }

    async fn send_prompt(
        &self,
        session_id: &str,
        prompt: &str,
    ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, AgentDriverError> {
        self.inner.send_prompt(session_id, prompt).await
    }

    async fn respond_permission(
        &self,
        _request_id: serde_json::Value,
        _option_id: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        std::future::pending::<()>().await;
        unreachable!()
    }

    async fn cancel_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
        self.inner.cancel_session(session_id).await
    }

    async fn close_session(&self, session_id: &str) -> Result<(), AgentDriverError> {
        self.inner.close_session(session_id).await
    }

    fn subscribe_session(&self, session_id: &str) -> mpsc::UnboundedReceiver<DriverEvent> {
        self.inner.subscribe_session(session_id)
    }

    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        self.inner.shutdown().await
    }
}

struct AllowAllPolicy;

impl PermissionPolicyPort for AllowAllPolicy {
    fn evaluate(&self, _request: &ToolInvocationRequest) -> PolicyDecision {
        PolicyDecision::Allow
    }

    fn evaluate_scoped(
        &self,
        _session_id: &AcpSessionId,
        _thread_id: &AcpThreadId,
        _request: &ToolInvocationRequest,
    ) -> PolicyDecision {
        PolicyDecision::Allow
    }

    fn record_decision(
        &self,
        _session_id: &AcpSessionId,
        _thread_id: &AcpThreadId,
        _request: &ToolInvocationRequest,
        _decision: PermissionDecision,
    ) {
    }
}

async fn wait_for_title_barrier(
    rx: &mut mpsc::Receiver<EngineStreamEvent>,
    expected_thread_id: &str,
    expected_title: &str,
    max_wait: Duration,
) {
    tokio::time::timeout(max_wait, async {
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
async fn slow_handle_event_and_queued_sync_leaf_do_not_starve_cancel_solicited() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("sqlite"));
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.worktree_snapshot = Some(Arc::new(SlowSnapshotPort {
        delay: Duration::from_millis(80),
    }));
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let driver = dummy_driver().await;

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (done_tx, done_rx) = oneshot::channel();
    let (start_ack_tx, start_ack_rx) = oneshot::channel();

    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-slow-slice".into(),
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
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), start_ack_rx)
        .await
        .expect("start ack timeout")
        .expect("start ack");

    for i in 0..10 {
        ev_tx
            .send(DriverEvent::ToolCall {
                session_id: "s-slow-slice".into(),
                tool_call_id: format!("tc-slow-{i}"),
                name: "write_file".into(),
                title: format!("Write {i}"),
                args: json!({"path": format!("f{i}.txt"), "content": "x"}),
                status: "pending".into(),
                kind: Some("write".into()),
                claude_tool_name: None,
                raw_input: None,
                parent_tool_use_id: None,
            })
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(10)).await;
    let (cancel_ack_tx, cancel_ack_rx) = oneshot::channel();
    cmd_tx.send(SessionListenerCmd::SyncLeaf(leaf)).unwrap();
    cmd_tx
        .send(SessionListenerCmd::CancelSolicited {
            ack_tx: cancel_ack_tx,
        })
        .unwrap();

    let started = tokio::time::Instant::now();
    let already_emitted = tokio::time::timeout(Duration::from_millis(500), cancel_ack_rx)
        .await
        .expect("CancelSolicited must preempt slow events within 500ms")
        .expect("cancel ack");
    assert!(!already_emitted);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "CancelSolicited elapsed {:?} must beat full 800ms slow event burst",
        started.elapsed()
    );
    assert!(done_rx.await.is_err());

    drop(ev_tx);
    drop(cmd_tx);
    tokio::time::timeout(Duration::from_secs(2), h)
        .await
        .expect("listener exit timeout")
        .expect("listener exit");
    let _ = driver.shutdown().await;
}

#[tokio::test]
async fn policy_auto_allow_respond_permission_timeout_does_not_freeze_listener() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("sqlite"));
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.policy = Some(Arc::new(AllowAllPolicy));
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let leaf: NodeId = parse_typed_id(&main.active_leaf_id).expect("leaf");
    let inner = dummy_driver().await;
    let driver: Arc<dyn AgentDriver> = Arc::new(HangingPermissionDriver {
        inner: Arc::clone(&inner),
    });
    let mut rx = engine.runtime.event_bus.subscribe();

    let (ev_tx, ev_rx) = mpsc::unbounded_channel();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let h = spawn_session_listener(
        Arc::clone(&engine.runtime),
        tid,
        main.thread_id.clone(),
        "s-perm-hang".into(),
        Arc::clone(&driver),
        leaf,
        ev_rx,
        cmd_rx,
    );

    ev_tx
        .send(DriverEvent::PermissionRequested {
            session_id: "s-perm-hang".into(),
            request_id: json!("hang-1"),
            tool_call_id: "tc-hang-1".into(),
            tool_name: "read_file".into(),
            title: "Read file".into(),
            args: json!({"path": "a.txt"}),
            kind: Some("read".into()),
            claude_tool_name: None,
            options: vec![AcpPermissionOption {
                option_id: "allow_once".into(),
                name: "Allow".into(),
                kind: "allow_once".into(),
            }],
        })
        .unwrap();
    ev_tx
        .send(DriverEvent::SessionInfoUpdate {
            session_id: "s-perm-hang".into(),
            title: "unfrozen".into(),
        })
        .unwrap();

    wait_for_title_barrier(
        &mut rx,
        &main.thread_id,
        "unfrozen",
        PERMISSION_CANCEL_TIMEOUT + Duration::from_secs(2),
    )
    .await;

    drop(ev_tx);
    drop(cmd_tx);
    tokio::time::timeout(Duration::from_secs(2), h)
        .await
        .expect("listener exit timeout")
        .expect("listener exit");
    let _ = inner.shutdown().await;
}
