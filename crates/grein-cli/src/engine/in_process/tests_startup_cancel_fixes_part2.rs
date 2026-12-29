use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use grein_acp::{
    AcpConfigOption, AcpInitializeResult, AcpSessionInfo, AcpSpawnConfig, AgentDriver,
    AgentDriverError, AgentDriverFactory, DriverEvent,
};
use grein_core::model::{ThreadId, ThreadStatus};
use grein_core::port::dto::TuiEngineEvent;
use grein_core::storage::sqlite::SqliteStorage;
use grein_workspace::allocator::WorkspaceError;
use grein_workspace::port::{
    AllocatedWorktree, CapturedSnapshot, SnapshotDiffOutput, SnapshotHandle, SnapshotRestoreStats,
    WorkspaceSnapshotPort,
};
use tokio::sync::{mpsc, Notify};
use tokio::time::timeout;

use super::super::ports::{AgentTurnPort, ThreadUseCasePort};
use super::super::types::{parse_typed_id, RegisteredAgentProvider};
use super::tests_startup_cancel_fixes::{
    build_startup_engine, StartupCancelStubDriver, StartupStubFactory,
};
use super::{EngineDependencies, InProcessEngine};
use crate::subagent_watch::NoopSubagentObserver;

struct BlockingSnapshotPort {
    entered: Arc<Notify>,
    unblock: Arc<Notify>,
    captured_cancel: Arc<Mutex<Option<Arc<AtomicBool>>>>,
}

#[async_trait]
impl WorkspaceSnapshotPort for BlockingSnapshotPort {
    async fn capture_snapshot(
        &self,
        dir: &Path,
        id: &str,
    ) -> Result<CapturedSnapshot, WorkspaceError> {
        self.capture_snapshot_cancellable(dir, id, Arc::new(AtomicBool::new(false)))
            .await
    }
    async fn capture_snapshot_cancellable(
        &self,
        _dir: &Path,
        id: &str,
        cancel: Arc<AtomicBool>,
    ) -> Result<CapturedSnapshot, WorkspaceError> {
        *self.captured_cancel.lock().unwrap() = Some(cancel);
        self.entered.notify_waiters();
        self.unblock.notified().await;
        Ok(CapturedSnapshot {
            handle: SnapshotHandle {
                snapshot_id: id.to_string(),
                backend_is_git: false,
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
        _d: &Path,
        _h: &SnapshotHandle,
    ) -> Result<SnapshotRestoreStats, WorkspaceError> {
        unreachable!()
    }
    async fn fork_worktree_from_snapshot(
        &self,
        _p: &Path,
        _h: &SnapshotHandle,
        _s: &str,
        _b: &str,
    ) -> Result<AllocatedWorktree, WorkspaceError> {
        unreachable!()
    }
    async fn diff_snapshots(
        &self,
        _d: &Path,
        _f: &SnapshotHandle,
        _t: Option<&SnapshotHandle>,
        _m: usize,
    ) -> Result<SnapshotDiffOutput, WorkspaceError> {
        unreachable!()
    }
    async fn delete_snapshot(&self, _p: &Path, _h: &SnapshotHandle) -> Result<(), WorkspaceError> {
        Ok(())
    }
}

struct SessionBlockingDriver {
    inner: StartupCancelStubDriver,
    entered: Arc<Notify>,
    unblock: Arc<Notify>,
    block_first_new_session: AtomicBool,
}

#[async_trait]
impl AgentDriver for SessionBlockingDriver {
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
        sys: Option<&str>,
    ) -> Result<AcpSessionInfo, AgentDriverError> {
        if self.block_first_new_session.swap(false, Ordering::SeqCst) {
            self.entered.notify_waiters();
            self.unblock.notified().await;
        }
        self.inner.new_session(cwd, sys).await
    }
    async fn set_config_option(
        &self,
        sid: &str,
        cid: &str,
        val: &str,
    ) -> Result<Vec<AcpConfigOption>, AgentDriverError> {
        self.inner.set_config_option(sid, cid, val).await
    }
    async fn send_prompt(
        &self,
        sid: &str,
        p: &str,
    ) -> Result<mpsc::UnboundedReceiver<DriverEvent>, AgentDriverError> {
        self.inner.send_prompt(sid, p).await
    }
    async fn respond_permission(
        &self,
        rid: serde_json::Value,
        oid: Option<&str>,
    ) -> Result<(), AgentDriverError> {
        self.inner.respond_permission(rid, oid).await
    }
    async fn cancel_session(&self, sid: &str) -> Result<(), AgentDriverError> {
        self.inner.cancel_session(sid).await
    }
    async fn close_session(&self, sid: &str) -> Result<(), AgentDriverError> {
        self.inner.close_session(sid).await
    }
    fn subscribe_session(&self, sid: &str) -> mpsc::UnboundedReceiver<DriverEvent> {
        self.inner.subscribe_session(sid)
    }
    async fn submit_prompt(&self, sid: &str, p: &str) -> Result<(), AgentDriverError> {
        self.inner.submit_prompt(sid, p).await
    }
    async fn shutdown(&self) -> Result<(), AgentDriverError> {
        self.inner.shutdown().await
    }
}

struct SessionBlockingFactory {
    driver: Arc<SessionBlockingDriver>,
}

#[async_trait]
impl AgentDriverFactory for SessionBlockingFactory {
    async fn spawn(&self, _cfg: &AcpSpawnConfig) -> Result<Arc<dyn AgentDriver>, AgentDriverError> {
        Ok(Arc::clone(&self.driver) as Arc<dyn AgentDriver>)
    }
}

fn build_engine_with_custom_driver(
    temp_dir: &Path,
    factory: Arc<dyn AgentDriverFactory>,
    snapshot_port: Option<Arc<dyn WorkspaceSnapshotPort>>,
) -> Arc<InProcessEngine> {
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let provider = RegisteredAgentProvider {
        id: "stub".into(),
        plugin_id: "agent.stub".into(),
        display_name: "Stub".into(),
        kind: "acp".into(),
        available: true,
        executable: Some("/bin/stub".into()),
        args: Vec::new(),
        auth_method: None,
        install_hint: None,
        driver_factory: factory,
        subagent_observer: Arc::new(NoopSubagentObserver::new()),
        quota_provider: None,
    };
    let mut deps = EngineDependencies::for_storage(storage, temp_dir.to_path_buf(), None);
    deps.providers = vec![provider];
    deps.worktree_snapshot = snapshot_port;
    Arc::new(InProcessEngine::with_dependencies(deps).expect("engine"))
}

#[tokio::test]
async fn startup_cancel_during_pre_turn_snapshot_aborts_immediately_and_sets_cancel_flag() {
    let temp = tempfile::tempdir().expect("tempdir");
    let snap_entered = Arc::new(Notify::new());
    let snap_unblock = Arc::new(Notify::new());
    let captured_cancel = Arc::new(Mutex::new(None));
    let snapshot_port = Arc::new(BlockingSnapshotPort {
        entered: Arc::clone(&snap_entered),
        unblock: Arc::clone(&snap_unblock),
        captured_cancel: Arc::clone(&captured_cancel),
    });
    let driver = Arc::new(StartupCancelStubDriver::new());
    let engine = build_engine_with_custom_driver(
        temp.path(),
        Arc::new(StartupStubFactory {
            driver: Arc::clone(&driver),
        }),
        Some(snapshot_port),
    );
    let main = engine.ensure_main_thread().await.expect("main");
    let tid: ThreadId = parse_typed_id(&main.thread_id).expect("tid");
    let mut rx = engine.subscribe_tui_events();

    let (eng_turn, m_id) = (Arc::clone(&engine), main.thread_id.clone());
    let turn_task =
        tokio::spawn(async move { eng_turn.send_turn_for_thread(&m_id, "slow snap").await });

    timeout(Duration::from_secs(2), snap_entered.notified())
        .await
        .expect("entered snapshot");
    let mut saw_connecting = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, TuiEngineEvent::ThreadStatusChanged { ref status, .. } if status == "connecting")
        {
            saw_connecting = true;
        }
    }
    assert!(
        saw_connecting,
        "connecting must be emitted before capture_pre_turn_snapshot"
    );

    engine
        .cancel_turn(&main.thread_id)
        .await
        .expect("cancel during snapshot");
    let res = timeout(Duration::from_secs(2), turn_task)
        .await
        .expect("turn aborted")
        .expect("join");
    assert!(res.is_ok());

    let flag = captured_cancel
        .lock()
        .unwrap()
        .clone()
        .expect("cancel flag passed");
    assert!(
        flag.load(Ordering::SeqCst),
        "CancelOnDrop must set cancel flag on abort"
    );

    snap_unblock.notify_waiters();
    tokio::time::sleep(Duration::from_millis(30)).await;
    let (mut saw_cancel, mut saw_snapshot) = (false, false);
    while let Ok(ev) = rx.try_recv() {
        match ev {
            TuiEngineEvent::TurnCancelled { .. } => saw_cancel = true,
            TuiEngineEvent::SnapshotCreated { .. } => saw_snapshot = true,
            _ => {}
        }
    }
    assert!(saw_cancel && !saw_snapshot);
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
    assert!(engine
        .runtime
        .storage
        .list_snapshots_for_thread(&tid)
        .unwrap()
        .is_empty());
    assert_eq!(driver.prompt_count.load(Ordering::SeqCst), 0);
    engine.shutdown().await;
}

#[tokio::test]
async fn agent_options_releases_thread_lock_before_wait_for_available_commands() {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver = Arc::new(StartupCancelStubDriver::new());
    let engine = build_startup_engine(temp.path(), Arc::clone(&driver));
    let main = engine.ensure_main_thread().await.expect("main");

    let (eng_opts, opts_tid) = (Arc::clone(&engine), main.thread_id.clone());
    let opts_task = tokio::spawn(async move { eng_opts.agent_options(&opts_tid).await });

    timeout(Duration::from_secs(2), async {
        loop {
            if engine
                .runtime
                .lock()
                .unwrap()
                .active_acp_sessions
                .contains_key(&main.thread_id)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("session created by agent_options");

    assert!(
        !opts_task.is_finished(),
        "agent_options should still be awaiting available_commands"
    );
    let lock_acquired = engine
        .runtime
        .thread_locks
        .try_acquire(&main.thread_id)
        .expect("try_acquire");
    assert!(
        lock_acquired.is_some(),
        "thread lock must be released before wait_for_available_commands"
    );
    drop(lock_acquired);

    let turn_start = std::time::Instant::now();
    timeout(
        Duration::from_millis(500),
        engine.send_turn_for_thread(&main.thread_id, "fast turn"),
    )
    .await
    .expect("send_turn must not wait for wait_for_available_commands")
    .expect("send_turn ok");
    assert!(turn_start.elapsed() < Duration::from_millis(500));

    let _ = timeout(Duration::from_secs(2), opts_task)
        .await
        .expect("opts finish")
        .expect("join")
        .expect("ok");
    engine.shutdown().await;
}

#[tokio::test]
async fn send_turn_preempts_in_flight_agent_options_startup_without_blocking() {
    let temp = tempfile::tempdir().expect("tempdir");
    let entered = Arc::new(Notify::new());
    let unblock = Arc::new(Notify::new());
    let driver = Arc::new(SessionBlockingDriver {
        inner: StartupCancelStubDriver::new(),
        entered: Arc::clone(&entered),
        unblock: Arc::clone(&unblock),
        block_first_new_session: AtomicBool::new(true),
    });
    let engine = build_engine_with_custom_driver(
        temp.path(),
        Arc::new(SessionBlockingFactory {
            driver: Arc::clone(&driver),
        }),
        None,
    );
    let main = engine.ensure_main_thread().await.expect("main");

    let (eng_opts, opts_tid) = (Arc::clone(&engine), main.thread_id.clone());
    let opts_task = tokio::spawn(async move { eng_opts.agent_options(&opts_tid).await });

    timeout(Duration::from_secs(2), entered.notified())
        .await
        .expect("entered new_session");
    timeout(
        Duration::from_secs(2),
        engine.send_turn_for_thread(&main.thread_id, "preempt options"),
    )
    .await
    .expect("send_turn must preempt agent_options without blocking")
    .expect("send_turn ok");
    assert_eq!(driver.inner.prompt_count.load(Ordering::SeqCst), 1);

    let opts_res = timeout(Duration::from_secs(2), opts_task)
        .await
        .expect("opts returned")
        .expect("join");
    assert!(opts_res.is_ok());

    unblock.notify_waiters();
    engine.shutdown().await;
}

#[tokio::test]
async fn cancel_while_queued_turn_awaits_thread_lock_cancels_promptly() {
    let temp = tempfile::tempdir().expect("tempdir");
    let driver = Arc::new(StartupCancelStubDriver::new());
    let engine = build_startup_engine(temp.path(), Arc::clone(&driver));
    let main = engine.ensure_main_thread().await.expect("main");
    let mut rx = engine.subscribe_tui_events();

    let held_lock = engine
        .runtime
        .acquire_thread_turn_lock(&main.thread_id)
        .await
        .expect("hold lock");
    let enq = engine
        .enqueue_thread_turn(&main.thread_id, "queued cancel", &[])
        .await
        .expect("enqueue");
    assert!(enq.started);

    tokio::time::sleep(Duration::from_millis(20)).await;
    engine
        .cancel_turn(&main.thread_id)
        .await
        .expect("cancel while awaiting lock");

    timeout(Duration::from_secs(1), async {
        loop {
            if matches!(rx.recv().await, Some(TuiEngineEvent::TurnCancelled { .. })) {
                break;
            }
        }
    })
    .await
    .expect("TurnCancelled emitted while thread lock is still held");

    drop(held_lock);
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(driver.prompt_count.load(Ordering::SeqCst), 0);
    engine.shutdown().await;
}
