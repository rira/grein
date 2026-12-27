use grein_core::model::ThreadKind;
use grein_core::port::dto::TuiEngineEvent;

use super::super::{EngineError, InProcessEngine, TerminalPtyUseCasePort, ThreadUseCasePort};

#[tokio::test]
async fn test_create_terminal_emits_metadata_updated_before_thread_created() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_dir = temp.path().join("term_dir");
    std::fs::create_dir_all(&work_dir).expect("mkdir");
    let canonical_dir = std::fs::canonicalize(&work_dir).expect("canonical");
    let db_path = temp.path().join("term_order.db");

    let engine =
        InProcessEngine::open_with_config(&db_path, canonical_dir.clone(), None).expect("open");
    let main = engine.ensure_main_thread().await.expect("main");
    let mut rx = engine.subscribe_tui_events();

    let term = engine
        .create_terminal(Some(&main.thread_id), Some("Ordered Term"), None, 24, 80)
        .await
        .expect("create_terminal");

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }

    let meta_idx = events
        .iter()
        .position(|ev| {
            matches!(
                ev,
                TuiEngineEvent::ThreadMetadataUpdated { meta }
                    if meta.iter().any(|m| {
                        m.thread_id == term.thread_id
                            && m.kind == ThreadKind::Terminal
                            && m.cwd.as_deref() == Some(canonical_dir.to_string_lossy().as_ref())
                    })
            )
        })
        .expect("expected ThreadMetadataUpdated containing new terminal meta");
    let created_idx = events
        .iter()
        .position(|ev| {
            matches!(
                ev,
                TuiEngineEvent::ThreadCreated { thread } if thread.id == term.thread_id
            )
        })
        .expect("expected ThreadCreated for terminal");

    assert!(
        meta_idx < created_idx,
        "ThreadMetadataUpdated (idx {meta_idx}) must precede ThreadCreated (idx {created_idx}): {events:?}"
    );
}

#[test]
fn test_resolve_terminal_cwd_tilde_edge_cases() {
    let temp = tempfile::tempdir().expect("tempdir");
    let workspace = temp.path().join("ws");
    let home = temp.path().join("fake_home");
    let home_sub = home.join("sub");
    std::fs::create_dir_all(&workspace).expect("mkdir ws");
    std::fs::create_dir_all(&home_sub).expect("mkdir home_sub");
    let canonical_home = std::fs::canonicalize(&home).expect("canonical home");
    let canonical_sub = std::fs::canonicalize(&home_sub).expect("canonical sub");

    let db_path = temp.path().join("tilde_unit.db");
    let engine = InProcessEngine::open_with_config(&db_path, workspace, None).expect("open");
    let home_str = canonical_home.to_string_lossy().into_owned();

    assert_eq!(
        engine
            .runtime
            .resolve_terminal_cwd_with_home(Some("~"), None, Some(&home_str))
            .expect("~ resolves"),
        home_str
    );
    assert_eq!(
        engine
            .runtime
            .resolve_terminal_cwd_with_home(Some("~/"), None, Some(&home_str))
            .expect("~/ resolves"),
        home_str
    );
    assert_eq!(
        engine
            .runtime
            .resolve_terminal_cwd_with_home(Some("~/sub"), None, Some(&home_str))
            .expect("~/sub resolves"),
        canonical_sub.to_string_lossy().as_ref()
    );
    assert_eq!(
        engine
            .runtime
            .resolve_terminal_cwd_with_home(Some("~//sub"), None, Some(&home_str))
            .expect("~//sub resolves without dropping home prefix"),
        canonical_sub.to_string_lossy().as_ref()
    );

    // Unset or empty HOME does not expand tilde.
    assert!(matches!(
        engine
            .runtime
            .resolve_terminal_cwd_with_home(Some("~"), None, None),
        Err(EngineError::InvalidParams(_))
    ));
    assert!(matches!(
        engine
            .runtime
            .resolve_terminal_cwd_with_home(Some("~/sub"), None, Some("")),
        Err(EngineError::InvalidParams(_))
    ));
    // ~otheruser is not expanded to $HOME.
    assert!(matches!(
        engine.runtime.resolve_terminal_cwd_with_home(
            Some("~otheruser/sub"),
            None,
            Some(&home_str)
        ),
        Err(EngineError::InvalidParams(_))
    ));
}

#[tokio::test]
async fn test_pending_pty_sizes_clamping_and_delete_cleanup() {
    let temp = tempfile::tempdir().expect("tempdir");
    let db_path = temp.path().join("pending_clamp.db");

    let term_id = {
        let engine = InProcessEngine::open_with_config(&db_path, temp.path().to_path_buf(), None)
            .expect("open");
        let _main = engine.ensure_main_thread().await.expect("main");
        let term = engine
            .create_terminal(None, Some("Clamp Term"), None, 24, 80)
            .await
            .expect("create");
        term.thread_id
    };

    let reopened = InProcessEngine::open_with_config(&db_path, temp.path().to_path_buf(), None)
        .expect("reopen");
    reopened
        .pty_resize(&term_id, 2, 5)
        .await
        .expect("clamped pending resize");
    assert_eq!(
        reopened
            .runtime
            .pending_pty_sizes
            .lock()
            .unwrap()
            .get(&term_id)
            .copied(),
        Some((4, 10))
    );

    // Zero resize leaves pending size untouched.
    reopened
        .pty_resize(&term_id, 0, 80)
        .await
        .expect("zero resize");
    assert_eq!(
        reopened
            .runtime
            .pending_pty_sizes
            .lock()
            .unwrap()
            .get(&term_id)
            .copied(),
        Some((4, 10))
    );

    reopened.delete_thread(&term_id).await.expect("delete");
    assert!(!reopened
        .runtime
        .pending_pty_sizes
        .lock()
        .unwrap()
        .contains_key(&term_id));
}

mod pty_perf_unit_tests {
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use grein_core::port::dto::{PtyScreenSnapshot, TuiEngineEvent};
    use grein_core::storage::sqlite::SqliteStorage;
    use grein_workspace::port::{PtySpawnerPort, TerminalPtyHandle};

    use super::super::super::{EngineDependencies, InProcessEngine, TerminalPtyUseCasePort};

    struct CountingPtyState {
        cwd: Option<String>,
        on_update: Arc<dyn Fn() + Send + Sync>,
    }

    struct CountingPtyHandle {
        state: Mutex<CountingPtyState>,
        poll_os_cwd_calls: AtomicUsize,
        try_write_calls: AtomicUsize,
        write_calls: AtomicUsize,
        force_would_block: AtomicBool,
        written_bytes: Mutex<Vec<u8>>,
    }

    impl CountingPtyHandle {
        fn trigger_update(&self) {
            let cb = Arc::clone(&self.state.lock().unwrap().on_update);
            cb();
        }

        fn set_cwd(&self, cwd: Option<String>) {
            self.state.lock().unwrap().cwd = cwd;
        }
    }

    impl TerminalPtyHandle for CountingPtyHandle {
        fn write_bytes(&self, bytes: &[u8]) -> io::Result<()> {
            self.write_calls.fetch_add(1, Ordering::SeqCst);
            self.written_bytes.lock().unwrap().extend_from_slice(bytes);
            Ok(())
        }

        fn try_write_bytes(&self, bytes: &[u8]) -> io::Result<usize> {
            self.try_write_calls.fetch_add(1, Ordering::SeqCst);
            if self.force_would_block.load(Ordering::SeqCst) {
                return Err(io::Error::from(io::ErrorKind::WouldBlock));
            }
            self.written_bytes.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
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
                rows: 24,
                cols: 80,
                cwd: self.state.lock().unwrap().cwd.clone(),
                ..Default::default()
            }
        }

        fn restart_in_cwd(&self, _cwd: &Path) -> io::Result<Arc<dyn TerminalPtyHandle>> {
            Err(io::Error::other("unsupported in test handle"))
        }

        fn is_exited(&self) -> bool {
            false
        }

        fn child_pid(&self) -> u32 {
            12345
        }

        fn live_cwd(&self) -> Option<PathBuf> {
            None
        }

        fn poll_os_cwd(&self) -> Option<String> {
            self.poll_os_cwd_calls.fetch_add(1, Ordering::SeqCst);
            None
        }

        fn terminal_title(&self) -> Option<String> {
            None
        }
    }

    struct CountingPtySpawner {
        last_handle: Mutex<Option<Arc<CountingPtyHandle>>>,
    }

    impl CountingPtySpawner {
        fn new() -> Self {
            Self {
                last_handle: Mutex::new(None),
            }
        }

        fn latest(&self) -> Arc<CountingPtyHandle> {
            Arc::clone(self.last_handle.lock().unwrap().as_ref().unwrap())
        }
    }

    impl PtySpawnerPort for CountingPtySpawner {
        fn spawn_with_env(
            &self,
            _cwd: &Path,
            _rows: u16,
            _cols: u16,
            _shell: Option<&str>,
            _extra_env: &[(&str, &str)],
            on_update: Arc<dyn Fn() + Send + Sync>,
        ) -> io::Result<Arc<dyn TerminalPtyHandle>> {
            let handle = Arc::new(CountingPtyHandle {
                state: Mutex::new(CountingPtyState {
                    cwd: None,
                    on_update,
                }),
                poll_os_cwd_calls: AtomicUsize::new(0),
                try_write_calls: AtomicUsize::new(0),
                write_calls: AtomicUsize::new(0),
                force_would_block: AtomicBool::new(false),
                written_bytes: Mutex::new(Vec::new()),
            });
            *self.last_handle.lock().unwrap() = Some(Arc::clone(&handle));
            Ok(handle)
        }
    }

    #[tokio::test]
    async fn test_leading_edge_pty_flush_is_immediate_from_idle_and_coalesces_bursts() {
        let temp = tempfile::tempdir().expect("tempdir");
        let storage = Arc::new(SqliteStorage::in_memory().expect("in-memory storage"));
        let spawner = Arc::new(CountingPtySpawner::new());
        let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
        deps.pty_spawner = Arc::clone(&spawner) as Arc<dyn PtySpawnerPort>;
        let engine = InProcessEngine::with_dependencies(deps).expect("engine");
        let mut rx = engine.subscribe_tui_events();

        let term = engine
            .create_terminal(None, Some("Immediate Flush"), None, 24, 80)
            .await
            .expect("create_terminal");
        let handle = spawner.latest();

        // Drain initial spawn events and wait past the 16ms cooldown so notifier is idle.
        tokio::time::sleep(Duration::from_millis(30)).await;
        while rx.try_recv().is_ok() {}

        // Leading-edge flush from idle must emit PtyScreenUpdated in < 5ms.
        let t0 = Instant::now();
        handle.trigger_update();
        let ev = tokio::time::timeout(Duration::from_millis(50), async {
            loop {
                match rx.recv().await {
                    Some(ev @ TuiEngineEvent::PtyScreenUpdated { .. }) => return ev,
                    Some(_) => continue,
                    None => panic!("event stream closed"),
                }
            }
        })
        .await
        .expect("leading-edge event timeout");
        let elapsed = t0.elapsed();
        assert!(matches!(
            ev,
            TuiEngineEvent::PtyScreenUpdated { ref thread_id, .. } if thread_id == &term.thread_id
        ));
        assert!(
            elapsed < Duration::from_millis(5),
            "expected leading-edge idle flush < 5ms, took {elapsed:?}"
        );

        // Burst within 16ms cooldown must coalesce into a single PtyScreenUpdated after cooldown.
        for _ in 0..5 {
            handle.trigger_update();
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let burst_ev = tokio::time::timeout(Duration::from_millis(100), async {
            loop {
                match rx.recv().await {
                    Some(ev @ TuiEngineEvent::PtyScreenUpdated { .. }) => return ev,
                    Some(_) => continue,
                    None => panic!("event stream closed"),
                }
            }
        })
        .await
        .expect("coalesced burst event");
        assert!(matches!(burst_ev, TuiEngineEvent::PtyScreenUpdated { .. }));
        tokio::time::sleep(Duration::from_millis(25)).await;
        let mut extra = 0usize;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, TuiEngineEvent::PtyScreenUpdated { .. }) {
                extra += 1;
            }
        }
        assert_eq!(
            extra, 0,
            "burst within 16ms cooldown must coalesce into 1 flush"
        );
    }

    #[tokio::test]
    async fn test_pty_notifier_throttles_poll_os_cwd_and_syncs_immediately_on_osc7() {
        let temp = tempfile::tempdir().expect("tempdir");
        let sub = temp.path().join("osc7_sub");
        std::fs::create_dir_all(&sub).expect("mkdir sub");
        let canon_sub = std::fs::canonicalize(&sub).expect("canon sub");
        let canon_sub_str = canon_sub.to_string_lossy().to_string();

        let storage = Arc::new(SqliteStorage::in_memory().expect("in-memory storage"));
        let spawner = Arc::new(CountingPtySpawner::new());
        let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
        deps.pty_spawner = Arc::clone(&spawner) as Arc<dyn PtySpawnerPort>;
        let engine = InProcessEngine::with_dependencies(deps).expect("engine");
        let mut rx = engine.subscribe_tui_events();

        let term = engine
            .create_terminal(None, Some("Cwd Throttle"), None, 24, 80)
            .await
            .expect("create_terminal");
        let handle = spawner.latest();

        // Wait for initial spawn flush to complete.
        tokio::time::sleep(Duration::from_millis(30)).await;
        while rx.try_recv().is_ok() {}
        let initial_polls = handle.poll_os_cwd_calls.load(Ordering::SeqCst);
        assert_eq!(initial_polls, 1);

        // Trigger multiple flushes spaced > 16ms apart, all within 500ms: poll_os_cwd must NOT rerun.
        for _ in 0..4 {
            handle.trigger_update();
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(
            handle.poll_os_cwd_calls.load(Ordering::SeqCst),
            1,
            "poll_os_cwd must be throttled for at least 500ms"
        );

        // Simulate OSC 7 updating snapshot.cwd: SQLite + ThreadMetadataUpdated must sync immediately!
        handle.set_cwd(Some(canon_sub_str.clone()));
        handle.trigger_update();
        let meta_ev = tokio::time::timeout(Duration::from_millis(200), async {
            loop {
                match rx.recv().await {
                    Some(ev @ TuiEngineEvent::ThreadMetadataUpdated { .. }) => return ev,
                    Some(_) => continue,
                    None => panic!("event stream closed"),
                }
            }
        })
        .await
        .expect("OSC 7 cwd change must emit ThreadMetadataUpdated immediately");
        match meta_ev {
            TuiEngineEvent::ThreadMetadataUpdated { meta } => {
                let entry = meta
                    .iter()
                    .find(|m| m.thread_id == term.thread_id)
                    .expect("terminal meta");
                assert_eq!(entry.cwd.as_deref(), Some(canon_sub_str.as_str()));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_pty_write_tries_inline_first_and_falls_back_on_would_block_or_large() {
        let temp = tempfile::tempdir().expect("tempdir");
        let storage = Arc::new(SqliteStorage::in_memory().expect("in-memory storage"));
        let spawner = Arc::new(CountingPtySpawner::new());
        let mut deps = EngineDependencies::for_storage(storage, temp.path().to_path_buf(), None);
        deps.pty_spawner = Arc::clone(&spawner) as Arc<dyn PtySpawnerPort>;
        let engine = InProcessEngine::with_dependencies(deps).expect("engine");

        let term = engine
            .create_terminal(None, Some("Hot Path"), None, 24, 80)
            .await
            .expect("create_terminal");
        let handle = spawner.latest();

        // Small write takes inline try_write_bytes without spawn_blocking write_bytes.
        engine
            .pty_write(&term.thread_id, b"ls\n".to_vec())
            .await
            .expect("inline pty_write");
        assert_eq!(handle.try_write_calls.load(Ordering::SeqCst), 1);
        assert_eq!(handle.write_calls.load(Ordering::SeqCst), 0);

        // WouldBlock falls back to write_bytes via spawn_blocking.
        handle.force_would_block.store(true, Ordering::SeqCst);
        engine
            .pty_write(&term.thread_id, b"pwd\n".to_vec())
            .await
            .expect("wouldblock fallback pty_write");
        assert_eq!(handle.try_write_calls.load(Ordering::SeqCst), 2);
        assert_eq!(handle.write_calls.load(Ordering::SeqCst), 1);

        // Large payload (> 4096 bytes) skips try_write_bytes and goes straight to write_bytes.
        handle.force_would_block.store(false, Ordering::SeqCst);
        let large = vec![b'x'; 5000];
        engine
            .pty_write(&term.thread_id, large.clone())
            .await
            .expect("large pty_write");
        assert_eq!(handle.try_write_calls.load(Ordering::SeqCst), 2);
        assert_eq!(handle.write_calls.load(Ordering::SeqCst), 2);

        let mut expected = Vec::new();
        expected.extend_from_slice(b"ls\npwd\n");
        expected.extend_from_slice(&large);
        assert_eq!(*handle.written_bytes.lock().unwrap(), expected);
    }
}
