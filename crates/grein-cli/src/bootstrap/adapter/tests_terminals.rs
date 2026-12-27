use std::sync::Arc;
use std::time::Duration;

use crate::engine::{
    AgentTurnPort, EngineError, EngineEvent, EngineEventPort, InProcessEngine,
    PermissionDecisionPayload, SessionSnapshot, ThreadSummary, ThreadUseCasePort, TranscriptEntry,
    TurnDispatchResult,
};
use grein_tui::engine_port::{TuiEngineEvent, TuiEnginePort};
use tokio::sync::mpsc;

use super::EngineClientPort;

#[tokio::test]
async fn test_engine_client_port_terminal_and_worktree_methods() {
    let temp = tempfile::tempdir().expect("tempdir");
    let _xdg = crate::test_env::isolate_xdg(temp.path()).await;
    let canon_temp = std::fs::canonicalize(temp.path()).expect("canon temp");
    let repo_root = temp.path().join("repo");
    std::fs::create_dir_all(&repo_root).expect("mkdir repo");
    let run_git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo_root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("git");
        assert!(status.success(), "git failed: {:?}", args);
    };
    run_git(&["init"]);
    run_git(&["config", "user.name", "Grein Test"]);
    run_git(&["config", "user.email", "test@grein.dev"]);
    std::fs::write(repo_root.join("file.txt"), "hello\n").expect("write");
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "init"]);

    let db_path = temp.path().join("session.db");
    let engine =
        InProcessEngine::open_with_config(&db_path, repo_root.clone(), None).expect("open");
    let port = EngineClientPort::new(engine);

    let session = port.hydrate_session().await.expect("hydrate");
    let main_id = session.active_thread_id.clone();

    let branch = port
        .fork_branch(&main_id, Some("wt-port"))
        .await
        .expect("fork");
    let wt_path = port
        .ensure_thread_worktree(&branch.id)
        .await
        .expect("ensure_thread_worktree");
    assert!(
        std::path::Path::new(&wt_path).starts_with(&canon_temp),
        "worktree {wt_path} must stay isolated inside {}",
        canon_temp.display()
    );
    assert!(std::path::Path::new(&wt_path).join(".git").exists());

    let term = port
        .create_terminal(Some(&branch.id), None, None, 24, 100)
        .await
        .expect("create_terminal");
    assert_eq!(term.title, "Terminal");

    port.pty_resize(&term.id, 30, 240)
        .await
        .expect("pty_resize");
    port.pty_write(&term.id, b"printf '\\nPORT_%s\\n' \"$(pwd)\"\n".to_vec())
        .await
        .expect("pty_write");

    let expected = format!("PORT_{wt_path}");
    let mut saw_output = false;
    let mut last_screen = String::new();
    for _ in 0..150 {
        let snap = port
            .pty_snapshot(&term.id, 30, 240)
            .await
            .expect("pty_snapshot");
        assert_eq!(snap.rows, 30);
        assert_eq!(snap.cols, 240);
        last_screen = snap.plain_text();
        if last_screen.lines().any(|l| l.trim() == expected) {
            saw_output = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(
        saw_output,
        "EngineClientPort must drive PTY in worktree cwd; last screen:\n{last_screen}"
    );
}

#[tokio::test]
async fn test_engine_client_port_create_terminal_non_live_emits_metadata_before_created() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_dir = temp.path().join("term_port_dir");
    std::fs::create_dir_all(&work_dir).expect("mkdir");
    let canonical_dir = std::fs::canonicalize(&work_dir).expect("canonical");
    let db_path = temp.path().join("port_order.db");

    let engine =
        InProcessEngine::open_with_config(&db_path, canonical_dir.clone(), None).expect("open");
    let port = EngineClientPort::new(engine);

    let session = port.hydrate_session().await.expect("hydrate");
    let mut rx = port.events_rx.lock().await.take().expect("events_rx");
    while rx.try_recv().is_ok() {}

    let term = port
        .create_terminal(
            Some(&session.active_thread_id),
            Some("Offline Term"),
            None,
            24,
            80,
        )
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
                        m.thread_id == term.id
                            && m.kind == grein_core::model::ThreadKind::Terminal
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
                TuiEngineEvent::ThreadCreated { thread } if thread.id == term.id
            )
        })
        .expect("expected ThreadCreated for terminal");

    assert!(
        meta_idx < created_idx,
        "non-live EngineClientPort ThreadMetadataUpdated (idx {meta_idx}) must precede ThreadCreated (idx {created_idx}): {events:?}"
    );
}

#[tokio::test]
async fn test_engine_client_port_pty_scroll_and_restart() {
    let temp = tempfile::tempdir().expect("tempdir");
    let work_dir = temp.path().join("port_pty_ws");
    std::fs::create_dir_all(&work_dir).expect("mkdir");
    let canonical_dir = std::fs::canonicalize(&work_dir).expect("canonical");
    let db_path = temp.path().join("port_pty.db");

    let engine =
        InProcessEngine::open_with_config(&db_path, canonical_dir.clone(), None).expect("open");
    let port = EngineClientPort::new(engine);

    let session = port.hydrate_session().await.expect("hydrate");
    let mut rx = port.subscribe_events().await.expect("subscribe");
    let term = port
        .create_terminal(
            Some(&session.active_thread_id),
            Some("Port Term"),
            None,
            24,
            80,
        )
        .await
        .expect("create_terminal");

    port.pty_write(
        &term.id,
        b"printf '\\n'; i=1; while [ \"$i\" -le 50 ]; do printf \"PORT_L_%02d\\n\" \"$i\"; i=$((i+1)); done; printf \"PORT_%s\" \"READY\"; read -r grein_pause; exit 7\n".to_vec(),
    )
    .await
    .expect("pty_write");

    let mut saw_50 = false;
    for _ in 0..150 {
        let snap = port.pty_snapshot(&term.id, 24, 80).await.expect("snapshot");
        let text = snap.plain_text();
        if text.lines().any(|l| l.trim() == "PORT_L_50")
            && text.lines().any(|l| l.trim() == "PORT_READY")
        {
            saw_50 = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(saw_50, "expected PORT_L_50 in EngineClientPort snapshot");

    let scrolled = port.pty_scroll(&term.id, 10).await.expect("pty_scroll");
    assert_eq!(scrolled.scrollback_offset, 10);
    let restored = port
        .pty_scroll(&term.id, -10)
        .await
        .expect("pty_scroll -10");
    assert_eq!(restored.scrollback_offset, 0);

    port.pty_write(&term.id, b"\n".to_vec())
        .await
        .expect("exit 7");
    let mut saw_exit = false;
    for _ in 0..150 {
        let snap = port
            .pty_snapshot(&term.id, 24, 80)
            .await
            .expect("snapshot exited");
        if snap.exited && snap.exit_code == Some(7) {
            saw_exit = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(saw_exit, "expected exit code 7 before restart");

    while rx.try_recv().is_ok() {}
    let restarted = port
        .pty_restart(&term.id, 26, 96)
        .await
        .expect("pty_restart");
    assert!(!restarted.exited);
    assert_eq!(restarted.exit_code, None);
    assert_eq!((restarted.rows, restarted.cols), (26, 96));

    let mut saw_restart_event = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(TuiEngineEvent::PtyScreenUpdated {
            thread_id,
            snapshot,
        })) = tokio::time::timeout(Duration::from_millis(150), rx.recv()).await
        {
            if thread_id == term.id
                && !snapshot.exited
                && snapshot.exit_code.is_none()
                && snapshot.rows == 26
                && snapshot.cols == 96
            {
                saw_restart_event = true;
                break;
            }
        }
    }
    assert!(
        saw_restart_event,
        "EngineClientPort::pty_restart must forward PtyScreenUpdated"
    );
}

#[tokio::test]
async fn test_engine_client_port_send_turn_cancellation_decrements_in_flight_and_flushes_errors() {
    use grein_core::port::dto::EngineStreamEvent;
    use std::sync::atomic::Ordering;

    struct SlowCancelEngine {
        started: Arc<tokio::sync::Notify>,
        stream_rx: std::sync::Mutex<Option<mpsc::Receiver<EngineStreamEvent>>>,
    }

    #[async_trait::async_trait]
    impl ThreadUseCasePort for SlowCancelEngine {
        async fn ensure_main_thread(&self) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn fork_thread(&self, _: Option<&str>) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn fork_thread_with_title(
            &self,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn create_root_thread(&self, _: Option<&str>) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn rename_thread(&self, _: &str, _: &str) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn list_threads(&self) -> Result<Vec<ThreadSummary>, EngineError> {
            Ok(Vec::new())
        }
        async fn get_transcript(&self) -> Result<Vec<TranscriptEntry>, EngineError> {
            Ok(Vec::new())
        }
        async fn get_thread_transcript(
            &self,
            _: &str,
        ) -> Result<Vec<TranscriptEntry>, EngineError> {
            Ok(Vec::new())
        }
        async fn merge_thread(&self, _: &str) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn merge_thread_with_summary(
            &self,
            _: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<ThreadSummary, EngineError> {
            unreachable!()
        }
        async fn snapshot(&self) -> Result<SessionSnapshot, EngineError> {
            unreachable!()
        }
    }

    #[async_trait::async_trait]
    impl AgentTurnPort for SlowCancelEngine {
        async fn send_turn(&self, _: &str) -> Result<TurnDispatchResult, EngineError> {
            unreachable!()
        }
        async fn send_turn_for_thread(
            &self,
            _: &str,
            _: &str,
        ) -> Result<TurnDispatchResult, EngineError> {
            self.started.notify_one();
            std::future::pending::<()>().await;
            unreachable!()
        }
        async fn resolve_permission(
            &self,
            _: PermissionDecisionPayload,
        ) -> Result<EngineEvent, EngineError> {
            unreachable!()
        }
        async fn cancel_turn(&self, _: &str) -> Result<(), EngineError> {
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl EngineEventPort for SlowCancelEngine {
        async fn ping(&self) -> Result<(), EngineError> {
            Ok(())
        }
        async fn subscribe_events(
            &self,
        ) -> Result<Option<mpsc::Receiver<EngineStreamEvent>>, EngineError> {
            Ok(self.stream_rx.lock().unwrap().take())
        }
    }
    super::impl_default_auxiliary_ports!(SlowCancelEngine);

    let (stream_tx, stream_rx) = mpsc::channel(64);
    let started = Arc::new(tokio::sync::Notify::new());
    let port = EngineClientPort::new(SlowCancelEngine {
        started: Arc::clone(&started),
        stream_rx: std::sync::Mutex::new(Some(stream_rx)),
    });

    let mut rx = port.subscribe_events().await.expect("subscribe");
    {
        let turn_fut = port.send_turn("t-1", "cancel me");
        tokio::pin!(turn_fut);
        tokio::select! {
            _ = &mut turn_fut => panic!("pending turn should not complete"),
            _ = async {
                started.notified().await;
                stream_tx
                    .try_send(EngineStreamEvent::Error {
                        message: "buffered during turn".to_string(),
                    })
                    .expect("send buffered error");
                tokio::time::sleep(Duration::from_millis(25)).await;
            } => {}
        }
    }

    assert_eq!(
        port.turn_dedup.in_flight_turns.load(Ordering::SeqCst),
        0,
        "cancelling send_turn must decrement in_flight_turns back to 0"
    );

    let first_err = tokio::time::timeout(Duration::from_millis(200), rx.recv())
        .await
        .expect("buffered error must flush on cancellation")
        .expect("channel open");
    assert!(matches!(
        first_err,
        TuiEngineEvent::Error { ref message } if message == "buffered during turn"
    ));

    stream_tx
        .try_send(EngineStreamEvent::Error {
            message: "after cancel".to_string(),
        })
        .expect("send post-cancel error");
    let second_err = tokio::time::timeout(Duration::from_millis(200), rx.recv())
        .await
        .expect("subsequent error must emit immediately after cancellation")
        .expect("channel open");
    assert!(matches!(
        second_err,
        TuiEngineEvent::Error { ref message } if message == "after cancel"
    ));
}

#[tokio::test]
async fn test_engine_client_port_save_theme_color_override_persists_and_resets() {
    use super::{InitialSessionMode, LazyPrefsRepository};
    use grein_core::port::outbound::PreferenceRepository;
    use grein_core::UserPrefsStore;
    use std::collections::BTreeMap;

    let temp = tempfile::tempdir().expect("tempdir");
    let db = temp.path().join("session.db");
    let engine =
        InProcessEngine::open_with_config(&db, temp.path().to_path_buf(), None).expect("open");
    let prefs = Arc::new(UserPrefsStore::in_memory().expect("in_memory prefs"));
    let port = EngineClientPort::new_with_mode_and_prefs(
        engine,
        InitialSessionMode::Agent,
        Arc::clone(&prefs) as Arc<dyn PreferenceRepository>,
    );

    port.save_theme_preference("nord")
        .await
        .expect("save theme");
    port.save_theme_color_override("accent", Some("#88c0d0"))
        .await
        .expect("save accent");
    port.save_theme_color_override("bg", Some("#2e3440"))
        .await
        .expect("save bg");

    let snap = port.load_preferences().await.expect("load_preferences");
    assert_eq!(snap.theme.as_deref(), Some("nord"));
    assert_eq!(
        snap.theme_overrides,
        BTreeMap::from([
            ("accent".into(), "#88c0d0".into()),
            ("bg".into(), "#2e3440".into()),
            ("name".into(), "nord".into()),
        ])
    );

    port.save_theme_color_override("accent", Some("#5e81ac"))
        .await
        .expect("overwrite accent");
    port.save_theme_color_override("bg", None)
        .await
        .expect("reset bg");
    assert_eq!(
        prefs.theme_prefs().expect("prefs theme_prefs"),
        BTreeMap::from([
            ("accent".into(), "#5e81ac".into()),
            ("name".into(), "nord".into())
        ])
    );
    assert!(port
        .save_theme_color_override("name", Some("#ffffff"))
        .await
        .is_err());

    let none_engine =
        InProcessEngine::open_with_config(&db, temp.path().to_path_buf(), None).expect("open 2");
    let none_port = EngineClientPort::new_with_mode_and_prefs(
        none_engine,
        InitialSessionMode::Agent,
        Arc::new(LazyPrefsRepository::for_path(None)),
    );
    none_port
        .save_theme_color_override("accent", Some("#88c0d0"))
        .await
        .expect_err("None path set must error");
    none_port
        .save_theme_color_override("accent", None)
        .await
        .expect_err("None path reset must error");
}
