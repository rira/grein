use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, Mutex};
use std::time::Duration;

use grein_core::model::ThreadId;
use grein_core::port::dto::{PtyScreenSnapshot, ShellCommandResult, TuiEngineEvent};
use grein_core::storage::sqlite::SqliteStorage;
use grein_workspace::driver::ShadowCopyIsolator;
use grein_workspace::port::{PtySpawnerPort, ShellExecutorPort, TerminalPtyHandle};
use tokio::time::timeout;

use super::super::types::parse_typed_id;
use super::super::{
    EngineDependencies, EngineError, InProcessEngine, ShellUseCasePort, TerminalPtyUseCasePort,
    ThreadUseCasePort, WorktreeUseCasePort,
};

struct StubSequenceShellExecutor {
    responses: Mutex<VecDeque<ShellCommandResult>>,
}

impl ShellExecutorPort for StubSequenceShellExecutor {
    fn run_shell_command(
        &self,
        _cwd: &Path,
        command: &str,
        _timeout: Duration,
        _max_output_bytes: usize,
    ) -> io::Result<ShellCommandResult> {
        let mut res = self
            .responses
            .lock()
            .expect("lock responses")
            .pop_front()
            .expect("queued shell response");
        res.command = command.to_string();
        Ok(res)
    }
}

#[tokio::test]
async fn test_run_shell_command_surfaces_timeout_indicator_in_stderr() {
    let temp = tempfile::tempdir().expect("tempdir");
    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory storage"));
    let shell = Arc::new(StubSequenceShellExecutor {
        responses: Mutex::new(VecDeque::from([
            ShellCommandResult {
                command: String::new(),
                stdout: "partial out\n".to_string(),
                stderr: String::new(),
                exit_code: -1,
                timed_out: true,
            },
            ShellCommandResult {
                command: String::new(),
                stdout: String::new(),
                stderr: "err line\n".to_string(),
                exit_code: -1,
                timed_out: true,
            },
            ShellCommandResult {
                command: String::new(),
                stdout: String::new(),
                stderr: "  \r\n".to_string(),
                exit_code: -1,
                timed_out: true,
            },
            ShellCommandResult {
                command: String::new(),
                stdout: String::new(),
                stderr: "normal err\n".to_string(),
                exit_code: 1,
                timed_out: false,
            },
        ])),
    });
    let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
    deps.shell = shell;
    let engine = InProcessEngine::with_dependencies(deps).expect("with_dependencies");
    let main = engine.ensure_main_thread().await.expect("main");
    let mut rx = engine.subscribe_tui_events();

    async fn recv_shell_output(rx: &mut tokio::sync::mpsc::UnboundedReceiver<TuiEngineEvent>) -> TuiEngineEvent {
        loop {
            let ev = timeout(Duration::from_secs(1), rx.recv())
                .await
                .expect("event timeout")
                .expect("event");
            if !matches!(ev, TuiEngineEvent::ExecutionSpanUpdated { .. }) {
                return ev;
            }
        }
    }

    let res_empty = engine
        .run_shell_command(&main.thread_id, "sleep 60")
        .await
        .expect("timed out empty stderr");
    assert!(res_empty.timed_out);
    assert_eq!(res_empty.stderr, "[command timed out after 30s]");
    let ev_empty = recv_shell_output(&mut rx).await;
    assert!(matches!(
        ev_empty,
        TuiEngineEvent::ShellOutput { stderr, .. } if stderr == "[command timed out after 30s]"
    ));

    let res_non_empty = engine
        .run_shell_command(&main.thread_id, "sleep 60 && echo err >&2")
        .await
        .expect("timed out non-empty stderr");
    assert!(res_non_empty.timed_out);
    assert_eq!(
        res_non_empty.stderr,
        "err line\n[command timed out after 30s]"
    );
    let ev_non_empty = recv_shell_output(&mut rx).await;
    assert!(matches!(
        ev_non_empty,
        TuiEngineEvent::ShellOutput { stderr, .. }
            if stderr == "err line\n[command timed out after 30s]"
    ));

    let res_ws = engine
        .run_shell_command(&main.thread_id, "sleep 60")
        .await
        .expect("timed out whitespace stderr");
    assert_eq!(res_ws.stderr, "[command timed out after 30s]");
    let _ = timeout(Duration::from_secs(1), rx.recv()).await;

    let res_normal = engine
        .run_shell_command(&main.thread_id, "false")
        .await
        .expect("non-timeout stderr");
    assert!(!res_normal.timed_out);
    assert_eq!(res_normal.stderr, "normal err\n");
}

struct BlockingGate {
    started_tx: Mutex<Option<std_mpsc::Sender<()>>>,
    release_rx: Mutex<Option<std_mpsc::Receiver<()>>>,
}

impl BlockingGate {
    fn new() -> (Arc<Self>, std_mpsc::Receiver<()>, std_mpsc::Sender<()>) {
        let (started_tx, started_rx) = std_mpsc::channel();
        let (release_tx, release_rx) = std_mpsc::channel();
        (
            Arc::new(Self {
                started_tx: Mutex::new(Some(started_tx)),
                release_rx: Mutex::new(Some(release_rx)),
            }),
            started_rx,
            release_tx,
        )
    }

    fn enter_and_wait(&self) {
        if let Some(tx) = self.started_tx.lock().unwrap().take() {
            let _ = tx.send(());
        }
        if let Some(rx) = self.release_rx.lock().unwrap().take() {
            let _ = rx.recv_timeout(Duration::from_secs(5));
        }
    }
}

struct StubTerminalHandle {
    rows: u16,
    cols: u16,
    dropped_count: Arc<AtomicUsize>,
    drop_gate: Option<Arc<BlockingGate>>,
}

impl Drop for StubTerminalHandle {
    fn drop(&mut self) {
        if let Some(gate) = self.drop_gate.take() {
            gate.enter_and_wait();
        }
        self.dropped_count.fetch_add(1, Ordering::SeqCst);
    }
}

impl TerminalPtyHandle for StubTerminalHandle {
    fn write_bytes(&self, _bytes: &[u8]) -> io::Result<()> {
        Ok(())
    }

    fn resize(&self, _rows: u16, _cols: u16) -> io::Result<()> {
        Ok(())
    }

    fn scroll(&self, _delta: isize) -> usize {
        0
    }

    fn set_scrollback(&self, _offset: usize) -> usize {
        0
    }

    fn snapshot(&self) -> PtyScreenSnapshot {
        PtyScreenSnapshot {
            rows: self.rows,
            cols: self.cols,
            ..Default::default()
        }
    }

    fn restart_in_cwd(&self, _cwd: &Path) -> io::Result<Arc<dyn TerminalPtyHandle>> {
        Err(io::Error::other("unsupported in stub"))
    }

    fn is_exited(&self) -> bool {
        false
    }

    fn child_pid(&self) -> u32 {
        99999
    }

    fn live_cwd(&self) -> Option<PathBuf> {
        None
    }

    fn poll_os_cwd(&self) -> Option<String> {
        None
    }

    fn terminal_title(&self) -> Option<String> {
        None
    }
}

struct GatedPtySpawner {
    spawn_count: Arc<AtomicUsize>,
    dropped_count: Arc<AtomicUsize>,
    spawn_gate: Mutex<Option<Arc<BlockingGate>>>,
    drop_gate: Mutex<Option<Arc<BlockingGate>>>,
}

impl PtySpawnerPort for GatedPtySpawner {
    fn spawn_with_env(
        &self,
        _cwd: &Path,
        rows: u16,
        cols: u16,
        _shell: Option<&str>,
        _extra_env: &[(&str, &str)],
        _on_update: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Arc<dyn TerminalPtyHandle>> {
        if let Some(gate) = self.spawn_gate.lock().unwrap().take() {
            gate.enter_and_wait();
        }
        self.spawn_count.fetch_add(1, Ordering::SeqCst);
        let drop_gate = self.drop_gate.lock().unwrap().take();
        Ok(Arc::new(StubTerminalHandle {
            rows,
            cols,
            dropped_count: Arc::clone(&self.dropped_count),
            drop_gate,
        }))
    }
}

#[tokio::test]
async fn test_delete_thread_serializes_with_ensure_pty_session_no_pty_leak() {
    let temp = tempfile::tempdir().expect("tempdir");
    let db_path = temp.path().join("pty_delete_race.db");

    // Case A: ensure_pty_session wins turn lock and blocks in spawn_with_env while delete_thread arrives.
    let term_id = {
        let engine =
            InProcessEngine::open_with_config(&db_path, temp.path().to_path_buf(), None)
                .expect("open");
        let _main = engine.ensure_main_thread().await.expect("main");
        let term = engine
            .create_terminal(None, Some("Race Term A"), None, 24, 80)
            .await
            .expect("create");
        term.thread_id
    };

    let (spawn_gate, spawn_started_rx, spawn_release_tx) = BlockingGate::new();
    let spawn_count_a = Arc::new(AtomicUsize::new(0));
    let dropped_count_a = Arc::new(AtomicUsize::new(0));
    let spawner_a = Arc::new(GatedPtySpawner {
        spawn_count: Arc::clone(&spawn_count_a),
        dropped_count: Arc::clone(&dropped_count_a),
        spawn_gate: Mutex::new(Some(spawn_gate)),
        drop_gate: Mutex::new(None),
    });
    let storage_a = Arc::new(SqliteStorage::open(&db_path).expect("reopen storage"));
    let mut deps_a = EngineDependencies::for_storage(storage_a, temp.path().to_path_buf(), None);
    deps_a.pty_spawner = spawner_a;
    let engine_a = Arc::new(InProcessEngine::with_dependencies(deps_a).expect("engine_a"));

    let eng_snap = Arc::clone(&engine_a);
    let tid_snap = term_id.clone();
    let snap_task = tokio::spawn(async move { eng_snap.pty_snapshot(&tid_snap, 24, 80).await });

    tokio::task::spawn_blocking(move || {
        spawn_started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("spawn_with_env started")
    })
    .await
    .expect("join spawn_started");

    let eng_del = Arc::clone(&engine_a);
    let tid_del = term_id.clone();
    let mut del_task = tokio::spawn(async move { eng_del.delete_thread(&tid_del).await });

    // delete_thread must wait for the in-flight ensure_pty_session turn lock before completing.
    assert!(
        timeout(Duration::from_millis(80), &mut del_task)
            .await
            .is_err(),
        "delete_thread must serialize on thread turn lock while ensure_pty_session is spawning"
    );

    spawn_release_tx.send(()).expect("release spawn");
    timeout(Duration::from_secs(5), snap_task)
        .await
        .expect("snap timeout")
        .expect("snap join")
        .expect("snap ok");
    timeout(Duration::from_secs(5), del_task)
        .await
        .expect("del timeout")
        .expect("del join")
        .expect("del ok");

    assert_eq!(spawn_count_a.load(Ordering::SeqCst), 1);
    assert_eq!(
        dropped_count_a.load(Ordering::SeqCst),
        1,
        "newly spawned PTY must be dropped by serialized delete_thread"
    );
    assert!(
        !engine_a
            .runtime
            .active_pty_sessions
            .lock()
            .unwrap()
            .contains_key(&term_id),
        "deleted thread must not leave PTY in active_pty_sessions"
    );

    // Case B: delete_thread wins turn lock and blocks dropping old PTY while ensure_pty_session arrives.
    let (drop_gate, drop_started_rx, drop_release_tx) = BlockingGate::new();
    let spawn_count_b = Arc::new(AtomicUsize::new(0));
    let dropped_count_b = Arc::new(AtomicUsize::new(0));
    let spawner_b = Arc::new(GatedPtySpawner {
        spawn_count: Arc::clone(&spawn_count_b),
        dropped_count: Arc::clone(&dropped_count_b),
        spawn_gate: Mutex::new(None),
        drop_gate: Mutex::new(Some(drop_gate)),
    });
    let storage_b = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let mut deps_b = EngineDependencies::for_storage(storage_b, temp.path().to_path_buf(), None);
    deps_b.pty_spawner = spawner_b;
    let engine_b = Arc::new(InProcessEngine::with_dependencies(deps_b).expect("engine_b"));
    let _main_b = engine_b.ensure_main_thread().await.expect("main_b");
    let term_b = engine_b
        .create_terminal(None, Some("Race Term B"), None, 24, 80)
        .await
        .expect("create_b");

    let eng_del_b = Arc::clone(&engine_b);
    let tid_del_b = term_b.thread_id.clone();
    let del_task_b = tokio::spawn(async move { eng_del_b.delete_thread(&tid_del_b).await });

    tokio::task::spawn_blocking(move || {
        drop_started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("drop started")
    })
    .await
    .expect("join drop_started");

    // active_pty_sessions is cleared and delete_thread holds turn lock while dropping old PTY.
    let eng_snap_b = Arc::clone(&engine_b);
    let tid_snap_b = term_b.thread_id.clone();
    let mut snap_task_b =
        tokio::spawn(async move { eng_snap_b.pty_snapshot(&tid_snap_b, 24, 80).await });

    assert!(
        timeout(Duration::from_millis(80), &mut snap_task_b)
            .await
            .is_err(),
        "pty_snapshot must wait for delete_thread turn lock"
    );

    drop_release_tx.send(()).expect("release drop");
    timeout(Duration::from_secs(5), del_task_b)
        .await
        .expect("del_b timeout")
        .expect("del_b join")
        .expect("del_b ok");
    let snap_res_b = timeout(Duration::from_secs(5), snap_task_b)
        .await
        .expect("snap_b timeout")
        .expect("snap_b join");
    assert!(
        matches!(snap_res_b, Err(EngineError::NotFound(_))),
        "ensure_pty_session must return NotFound after thread deleted under lock, got {snap_res_b:?}"
    );
    assert_eq!(
        spawn_count_b.load(Ordering::SeqCst),
        1,
        "ensure_pty_session must not spawn an orphaned PTY after thread deletion"
    );
    assert!(
        !engine_b
            .runtime
            .active_pty_sessions
            .lock()
            .unwrap()
            .contains_key(&term_b.thread_id)
    );
}

#[tokio::test]
async fn test_switch_thread_worktree_noop_in_nongit_shadow_workspace() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _xdg = crate::test_env::isolate_xdg(temp.path()).await;

    let non_git_dir = temp.path().join("plain_ws");
    std::fs::create_dir_all(&non_git_dir).expect("mkdir plain_ws");
    std::fs::write(non_git_dir.join("note.txt"), "hello\n").expect("write file");

    let spawn_count = Arc::new(AtomicUsize::new(0));
    let dropped_count = Arc::new(AtomicUsize::new(0));
    let spawner = Arc::new(GatedPtySpawner {
        spawn_count: Arc::clone(&spawn_count),
        dropped_count,
        spawn_gate: Mutex::new(None),
        drop_gate: Mutex::new(None),
    });

    let storage = Arc::new(SqliteStorage::in_memory().expect("in_memory"));
    let mut deps = EngineDependencies::for_storage(storage, non_git_dir.clone(), None);
    deps.workspace = Arc::new(ShadowCopyIsolator::new());
    deps.pty_spawner = spawner;
    let engine = InProcessEngine::with_dependencies(deps).expect("engine");

    let main = engine.ensure_main_thread().await.expect("main");
    let main_tid: ThreadId = parse_typed_id(&main.thread_id).expect("main_tid");
    let agent_shadow = engine
        .ensure_thread_worktree(&main.thread_id)
        .await
        .expect("agent shadow");
    engine
        .runtime
        .storage
        .update_thread_acp_session_id(&main_tid, Some("sess-keep"))
        .expect("set acp_session_id");

    let term = engine
        .create_terminal(None, Some("Shadow Term"), None, 24, 80)
        .await
        .expect("create_terminal");
    let term_shadow = engine
        .ensure_thread_worktree(&term.thread_id)
        .await
        .expect("term shadow");
    let spawns_before = spawn_count.load(Ordering::SeqCst);

    let switched_term = engine
        .switch_thread_worktree(&term.thread_id, &term_shadow)
        .await
        .expect("noop terminal switch");
    assert_eq!(switched_term, term_shadow);
    assert_eq!(
        spawn_count.load(Ordering::SeqCst),
        spawns_before,
        "no-op switch on same non-git shadow dir must not respawn PTY"
    );

    let switched_agent = engine
        .switch_thread_worktree(&main.thread_id, &agent_shadow)
        .await
        .expect("noop agent switch");
    assert_eq!(switched_agent, agent_shadow);
    assert_eq!(
        engine
            .runtime
            .storage
            .get_thread(&main_tid)
            .expect("get_thread")
            .expect("thread")
            .acp_session_id
            .as_deref(),
        Some("sess-keep"),
        "no-op switch on same non-git shadow dir must not reset ACP session"
    );
}
