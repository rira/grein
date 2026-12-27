use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::Widget;
use tokio::sync::mpsc;

use crate::app::{App, AppAction, ThreadItem};
use crate::clipboard::{encode_osc52, ClipboardWriterBackend, Osc52Backend, MAX_OSC52_RAW_BYTES};
use crate::diff_card::DiffCard;
use crate::engine_port::{
    HydratedSession, HydratedThread, HydratedTurn, ThreadMeta, TuiEngineEvent, TuiEnginePort,
};
use crate::fuzzy::fuzzy_match_positions;
use crate::link_opener::prepare_link_target;
use crate::markdown::is_allowed_link_url;
use crate::pager::split_pager_command;
use crate::terminal::port::sanitize_notification_text;
use crate::terminal::providers::{sanitize_osc52_payload, GenericXtermProvider, TmuxProvider};
use crate::terminal::{sanitize_osc8_url, TerminalAdapter};

use super::dispatch_loop::RunnerDispatchState;
use super::dispatch_trace::export_execution_trace_blocking;
use super::local_events::clear_thread_queue_tracking;
use super::reader_guard::ReaderStopGuard;
use super::reconnect::apply_reconnected_session;
use super::reconnect_helpers::{
    apply_thread_cwd_changed, handle_hydration_failed, handle_session_hydrated,
    maybe_retry_hydration, MAX_HYDRATION_RETRIES,
};

#[test]
fn crit19_file_links_are_default_denied_across_link_surfaces() {
    for raw in [
        "file:///etc/passwd",
        "FILE://localhost/tmp/secret.txt#L1",
        "/etc/passwd",
        "./local.rs",
    ] {
        assert!(prepare_link_target(raw).is_err(), "link_opener: {raw}");
        assert!(!is_allowed_link_url(raw), "markdown: {raw}");
        assert_eq!(sanitize_osc8_url(raw), None, "osc8: {raw}");
    }
    assert!(prepare_link_target("https://example.com").is_ok());
    assert!(prepare_link_target("http://localhost:8080/ok").is_ok());
    assert!(prepare_link_target("mailto:dev@example.com").is_ok());
}

#[test]
fn imp25_osc52_sanitizes_breakout_and_caps_payload_and_notification_text() {
    let injected = "YWJj\x07\x1b]52;c;ZXZpbA==\x07\u{9c}\n\r;";
    assert_eq!(sanitize_osc52_payload(injected), "YWJj52cZXZpbA==");

    let tmux_seq = TmuxProvider.encode_osc52("YWJj\x07\x1b\\evil");
    assert_eq!(tmux_seq, "\x1bPtmux;\x1b\x1b]52;c;YWJjevil\x07\x1b\\");

    let generic_seq = GenericXtermProvider.encode_osc52("YWJj\x07\x1b\\evil");
    assert_eq!(generic_seq, "\x1b]52;c;YWJjevil\x07");

    let oversized = "a".repeat(MAX_OSC52_RAW_BYTES + 1);
    assert!(encode_osc52(&oversized, false).is_empty());
    let max_raw = "a".repeat(MAX_OSC52_RAW_BYTES);
    let encoded_max = encode_osc52(&max_raw, false);
    assert!(!encoded_max.is_empty());
    assert!(encoded_max.len() <= 100_000 + "\x1b]52;c;\x07".len());
    let oversized_b64 = "A".repeat(100_001);
    assert!(GenericXtermProvider.encode_osc52(&oversized_b64).is_empty());
    assert!(TmuxProvider.encode_osc52(&oversized_b64).is_empty());

    let sink = Arc::new(std::sync::Mutex::new(Vec::new()));
    let backend = Osc52Backend::with_sink(false, Arc::clone(&sink));
    let err = backend
        .write(&oversized)
        .expect_err("oversized OSC52 must fail to trigger fallback");
    assert!(err.contains("limit"), "{err}");
    assert!(sink.lock().unwrap().is_empty());

    let long_notif = format!("hello;\x1b[31m{}", "x".repeat(400));
    let sanitized = sanitize_notification_text(&long_notif);
    assert!(!sanitized.contains(';'));
    assert!(!sanitized.contains('\x1b'));
    assert_eq!(sanitized.chars().count(), 256);
}

#[test]
fn nit09_fuzzy_turkish_i_matches_and_respects_case_folding() {
    let m1 = fuzzy_match_positions("İstanbul", "ist").expect("İ matches i");
    assert_eq!(m1.1, vec![0, 1, 2]);
    let m2 = fuzzy_match_positions("İstanbul", "İst").expect("İ matches İ");
    assert_eq!(m2.1, vec![0, 1, 2]);
    assert_eq!(fuzzy_match_positions("istanbul", "İst"), None);
}

#[test]
fn nit10_diff_card_handles_zero_and_narrow_areas() {
    let card = DiffCard::builder()
        .diff_content("+very long added line that exceeds width")
        .reply_anchor("anchor-name-exceeding-width")
        .build();
    let mut empty_buf = Buffer::empty(Rect::new(0, 0, 0, 0));
    (&card).render(Rect::new(0, 0, 0, 0), &mut empty_buf);
    card.render_badge(&mut empty_buf, Rect::new(0, 0, 0, 0));
    let mut narrow_buf = Buffer::empty(Rect::new(0, 0, 5, 2));
    (&card).render(Rect::new(0, 0, 5, 2), &mut narrow_buf);
}

#[test]
fn nit11_pager_command_splits_quotes_and_rejects_unterminated() {
    assert_eq!(
        split_pager_command("less -R '+/foo bar' \"--prompt=a b\"").unwrap(),
        vec!["less", "-R", "+/foo bar", "--prompt=a b"]
    );
    assert_eq!(
        split_pager_command("cat\\ -n \"hello\\\"world\"").unwrap(),
        vec!["cat -n", "hello\"world"]
    );
    assert!(split_pager_command("less \"unterminated").is_err());
    assert!(split_pager_command("less 'unterminated").is_err());
}

#[test]
fn imp24_clear_thread_queue_tracking_clears_retries_and_merges() {
    let mut state = RunnerDispatchState::default();
    state
        .agent_options_retries
        .insert("t1".to_string(), (2, Instant::now()));
    state.pending_local_merges.insert("t1".to_string(), 3);
    state.fallback_applied_merges.insert("t1".to_string(), 1);
    state
        .agent_options_retries
        .insert("t2".to_string(), (1, Instant::now()));

    clear_thread_queue_tracking(&mut state, "t1");

    assert!(!state.agent_options_retries.contains_key("t1"));
    assert!(!state.pending_local_merges.contains_key("t1"));
    assert!(!state.fallback_applied_merges.contains_key("t1"));
    assert!(state.agent_options_retries.contains_key("t2"));
}

#[test]
fn imp22_thread_cwd_changed_queues_autocomplete_with_live_generation() {
    let mut app = App::new();
    app.thread_store.active_thread_id = "t1".to_string();
    app.thread_store.thread_meta.insert(
        "t1".to_string(),
        ThreadMeta {
            thread_id: "t1".to_string(),
            cwd: Some("/old".to_string()),
            ..ThreadMeta::default()
        },
    );
    app.composer.autocomplete_context_generation = 4;

    apply_thread_cwd_changed(&mut app, "t1".to_string(), "/new".to_string());

    assert_eq!(
        app.thread_store.thread_meta["t1"].cwd.as_deref(),
        Some("/new")
    );
    assert_eq!(app.composer.last_autocomplete_cwd.as_deref(), Some("/new"));
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::FetchAutocompleteContext { cwd: Some(c), generation }
            if c == "/new" && *generation >= 5
    )));
}

#[test]
fn pinc_stale_cancelling_clears_when_status_becomes_idle() {
    let mut app = App::new();
    app.thread_store.threads.push(ThreadItem {
        id: "t1".to_string(),
        title: "Main".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });
    app.thread_store.active_thread_id = "t1".to_string();
    app.thread_store
        .cancelling_threads
        .insert("t1".to_string(), "work".to_string());
    app.interaction.status_notice = Some("Cancelling [Main]: \"work\"".to_string());

    app.clear_stale_cancelling_for_status("t1", "streaming");
    assert!(app.thread_store.cancelling_threads.contains_key("t1"));

    app.clear_stale_cancelling_for_status("t1", "idle");
    assert!(!app.thread_store.cancelling_threads.contains_key("t1"));
    assert!(app.interaction.status_notice.is_none());
}

fn stale_streaming_session() -> HydratedSession {
    HydratedSession {
        active_thread_id: "t1".to_string(),
        threads: vec![HydratedThread {
            id: "t1".to_string(),
            title: "Main".to_string(),
            active_user_node_id: Some("u1".to_string()),
            turns: vec![HydratedTurn {
                id: "u1".to_string(),
                role: "user".to_string(),
                content: "hi".to_string(),
            }],
            ..HydratedThread::default()
        }],
    }
}

#[test]
fn pinc_hydration_failure_schedules_bounded_retries_and_resets_after_exhaustion() {
    let mut app = App::new();
    let mut state = RunnerDispatchState::default();

    for attempt in 1..=MAX_HYDRATION_RETRIES {
        handle_hydration_failed(&mut app, &mut state, "timeout".to_string());
        assert_eq!(state.hydration_retry_attempts, attempt);
        assert!(state.hydration_retry_at.is_some());
        state.hydration_retry_at = Some(Instant::now() - Duration::from_millis(1));
        assert!(maybe_retry_hydration(&mut app, &mut state, Instant::now()));
        assert!(state.hydration_in_flight);
        app.pending_actions.clear();
    }
    handle_hydration_failed(&mut app, &mut state, "timeout".to_string());
    assert!(state.hydration_retry_at.is_none());
    assert_eq!(state.hydration_retry_attempts, 0);
}

#[test]
fn pinc_stale_hydration_preserves_idle_after_in_flight_terminal_event() {
    let mut app = App::new();
    let mut state = RunnerDispatchState::default();
    state.terminal_since_hydration.insert("t1".to_string());
    let stale_session = stale_streaming_session();

    handle_session_hydrated(&mut app, &mut state, &stale_session, Vec::new());
    assert_eq!(
        app.thread_store
            .thread_statuses
            .get("t1")
            .map(String::as_str),
        Some("idle")
    );
    assert!(!app.thread_store.streaming_assistant_threads.contains("t1"));
}

#[test]
fn pinc_direct_reconnected_session_keeps_completed_receipt_thread_idle() {
    let mut app = App::new();
    app.thread_store.active_thread_id = "t1".to_string();
    app.thread_store
        .thread_statuses
        .insert("t1".to_string(), "idle".to_string());
    let blocks = app
        .thread_store
        .thread_blocks
        .entry("t1".to_string())
        .or_default();
    blocks.push_user("hi");
    blocks.push_turn_receipt(1500, 0, None, None);

    apply_reconnected_session(&mut app, &stale_streaming_session(), Vec::new());
    assert_eq!(
        app.thread_store
            .thread_statuses
            .get("t1")
            .map(String::as_str),
        Some("idle")
    );
}

#[cfg(unix)]
struct TempDirGuard(std::path::PathBuf);

#[cfg(unix)]
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
#[test]
fn imp26_export_execution_trace_refuses_symlink_target() {
    let dir_guard = TempDirGuard(std::env::temp_dir().join(format!(
        "grein-ws7-trace-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )));
    let dir = &dir_guard.0;
    std::fs::create_dir_all(dir).unwrap();
    let real_file = dir.join("real.ndjson");
    let link_file = dir.join("link.ndjson");
    std::fs::write(&real_file, "keep").unwrap();
    std::os::unix::fs::symlink(&real_file, &link_file).unwrap();

    let err = export_execution_trace_blocking(link_file, &[])
        .expect_err("symlink trace export must be refused");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(std::fs::read_to_string(&real_file).unwrap(), "keep");

    let regular = dir.join("out.ndjson");
    let saved = export_execution_trace_blocking(regular.clone(), &[]).unwrap();
    assert!(saved.exists());
}

#[tokio::test]
async fn crit21_reader_stop_guard_surfaces_reader_panic() {
    let stop = Arc::new(AtomicBool::new(false));
    let handle = std::thread::spawn(|| -> std::io::Result<()> {
        panic!("boom");
    });
    let guard = ReaderStopGuard::new(stop, handle);
    let err = guard
        .finish()
        .await
        .expect_err("panic must surface as io::Error");
    assert!(err.to_string().contains("panicked"), "{err}");
}

struct ClosingStreamEngine {
    ready: Arc<tokio::sync::Notify>,
}

#[async_trait::async_trait]
impl TuiEnginePort for ClosingStreamEngine {
    async fn hydrate_session(&self) -> std::io::Result<HydratedSession> {
        Ok(HydratedSession {
            active_thread_id: "t1".to_string(),
            threads: vec![HydratedThread {
                id: "t1".to_string(),
                title: "Main".to_string(),
                ..HydratedThread::default()
            }],
        })
    }
    async fn send_turn(&self, _: &str, _: &str) -> std::io::Result<()> {
        Ok(())
    }
    async fn fork_thread(&self, _: &str, _: &str) -> std::io::Result<String> {
        Ok("f1".to_string())
    }
    async fn merge_thread(&self, _: &str, _: &str) -> std::io::Result<()> {
        Ok(())
    }
    async fn resolve_permission(&self, _: &str, _: bool) -> std::io::Result<()> {
        Ok(())
    }
    async fn subscribe_events(&self) -> std::io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
        let (tx, rx) = mpsc::unbounded_channel();
        drop(tx);
        Ok(rx)
    }
    async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
        self.ready.notify_one();
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn imp23_closed_engine_events_triggers_disconnect_instead_of_hanging() {
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    let ready = Arc::new(tokio::sync::Notify::new());
    let mut term = Terminal::new(TestBackend::new(120, 24)).unwrap();
    let engine: Arc<dyn TuiEnginePort> = Arc::new(ClosingStreamEngine {
        ready: Arc::clone(&ready),
    });
    let (key_tx, key_rx) = mpsc::unbounded_channel();
    let mut app = App::new();
    app.services.attached_to_daemon = true;
    tokio::spawn(async move {
        ready.notified().await;
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        let _ = key_tx.send(crossterm::event::Event::FocusGained);
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        drop(key_tx);
    });
    let res = super::run_with_engine_events_exit(&mut term, app, engine, key_rx).await;
    assert!(res.is_ok());
    let buf = term.backend().buffer();
    let mut screen = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            screen.push_str(buf[(x, y)].symbol());
        }
    }
    assert!(
        screen.contains("event stream closed"),
        "expected disconnect notice on closed engine_events stream, got: {screen}"
    );
}
