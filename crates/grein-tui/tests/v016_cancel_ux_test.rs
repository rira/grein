use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::ThreadKind;
use grein_tui::app::{render_cache::StatusNoticeKind, App, AppAction, FocusedPane, SidebarView};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, QueuedTurnSummary, ThreadMeta, TuiEngineEvent,
};
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, draw_frame_mut};
use grein_tui::selection::{PaneSelection, SelectionPane};
use grein_tui::split::SlotId;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn render_screen(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn build_split_ready_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "a1".to_string(),
                    title: "Agent One".to_string(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a2".to_string(),
                    title: "Agent Two".to_string(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
            ],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![
                ThreadMeta {
                    thread_id: "a1".to_string(),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repos/grein".to_string()),
                    agent_provider: Some("agy".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "a2".to_string(),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repos/grein".to_string()),
                    agent_provider: Some("agy".to_string()),
                    ..ThreadMeta::default()
                },
            ],
        },
    );
    app
}

#[test]
fn focused_pane_only_ctrl_c_selection_guard_in_split_and_single_pane() {
    let mut app = build_split_ready_app();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::StreamChunk {
            thread_id: "a1".to_string(),
            content: "alpha_pane_token".to_string(),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::UserTurnStarted {
            thread_id: "a2".to_string(),
            queue_id: None,
            user_node_id: "u-2".to_string(),
            content: "Refactor split cancel UX".to_string(),
            attachment_count: 0,
        },
    );
    app.thread_store
        .thread_statuses
        .insert("a2".to_string(), "streaming".to_string());

    // Pin a1 in Slot 1, focus Stage (Slot 2) on a2
    app.execute_sidebar_command(":pin a1 1");
    app.request_activate_thread("a2", true);
    assert!(app.split.is_split());
    assert_eq!(app.active_thread_id(), "a2");
    assert_eq!(app.split.focused_pane, SlotId::Slot2);
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Simulate active selection in unfocused Slot 1 (a1)
    app.split.selection_slot = Some(SlotId::Slot1);
    app.interaction.pane_selection = Some(PaneSelection {
        pane: SelectionPane::Transcript,
        thread_id: Some("a1".to_string()),
        anchor: (0, 0),
        focus: (0, 15),
        dragging: false,
        drag_moved: true,
        press_pos: None,
        cell_cols: None,
        selected_text: Some("alpha_pane_token".to_string()),
    });
    app.pending_actions.clear();
    app.interaction.last_copied_text = None;

    // Plain Ctrl+C MUST NOT copy unfocused Slot 1 selection; it MUST cancel focused Slot 2 (a2)
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert!(
        app.interaction.last_copied_text.is_none(),
        "plain Ctrl+C must not copy unfocused split pane selection"
    );
    assert!(
        app.interaction.pane_selection.is_some(),
        "unfocused selection should stay intact when Ctrl+C cancels focused pane"
    );
    assert!(
        app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::CancelTurn { thread_id } if thread_id == "a2")),
        "plain Ctrl+C must cancel busy focused thread a2: {:?}",
        app.pending_actions
    );
    assert!(app.thread_store.cancelling_threads.contains_key("a2"));

    // Ctrl+Shift+C still copies any selection regardless of focused pane
    assert!(app.handle_key_event(key(
        KeyCode::Char('C'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT
    )));
    assert_eq!(
        app.interaction.last_copied_text.as_deref(),
        Some("alpha_pane_token")
    );
    assert!(app.interaction.pane_selection.is_none());

    // Unsplit: WorktreeDiff selection while Composer is focused does NOT hijack plain Ctrl+C
    app.execute_sidebar_command(":unpin-all");
    app.switch_thread("a1");
    app.set_focus(FocusedPane::Composer);
    app.thread_store
        .thread_statuses
        .insert("a1".to_string(), "streaming".to_string());
    app.interaction.last_copied_text = None;
    app.pending_actions.clear();
    app.interaction.pane_selection = Some(PaneSelection {
        pane: SelectionPane::WorktreeDiff,
        thread_id: None,
        anchor: (0, 0),
        focus: (0, 8),
        dragging: false,
        drag_moved: true,
        press_pos: None,
        cell_cols: None,
        selected_text: Some("+diff_row".to_string()),
    });
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert!(app.interaction.last_copied_text.is_none());
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::CancelTurn { thread_id } if thread_id == "a1")));
    assert!(app.handle_key_event(key(
        KeyCode::Char('C'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT
    )));
    assert_eq!(
        app.interaction.last_copied_text.as_deref(),
        Some("+diff_row")
    );
}

#[test]
fn active_thread_busy_includes_connecting_and_waiting_and_excludes_permission_required() {
    let mut app = build_split_ready_app();
    for status in ["connecting", "waiting"] {
        app.thread_store
            .thread_statuses
            .insert("a1".to_string(), status.to_string());
        assert!(
            app.active_thread_is_busy(),
            "status {status} must count as busy"
        );
        app.pending_actions.clear();
        assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
        assert!(
            matches!(
                app.pending_actions.pop_front(),
                Some(AppAction::CancelTurn { ref thread_id }) if thread_id == "a1"
            ),
            "Ctrl+C during {status} must queue CancelTurn"
        );
    }

    app.thread_store.cancelling_threads.remove("a1");
    app.thread_store
        .thread_statuses
        .insert("a1".to_string(), "permission_required".to_string());
    assert!(
        !app.active_thread_is_busy(),
        "permission_required must NOT count as busy"
    );
    app.pending_actions.clear();
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert!(
        app.pending_actions.is_empty(),
        "Ctrl+C during permission_required must not queue CancelTurn"
    );
}

#[test]
fn scoped_cancel_initiation_sets_timed_notice_pauses_queue_and_truncates_prompt() {
    let mut app = build_split_ready_app();
    let long_prompt = "Implement distributed locking across all worker nodes carefully";
    apply_engine_event(
        &mut app,
        TuiEngineEvent::UserTurnStarted {
            thread_id: "a1".to_string(),
            queue_id: None,
            user_node_id: "u1".to_string(),
            content: long_prompt.to_string(),
            attachment_count: 0,
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnQueueUpdated {
            thread_id: "a1".to_string(),
            queued: vec![QueuedTurnSummary {
                queue_id: "q1".to_string(),
                content: "follow up".to_string(),
                attachment_count: 0,
                created_at_ms: 100,
            }],
            paused: false,
        },
    );
    app.pending_actions.clear();

    assert!(app.handle_key_event(key(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::CancelTurn { ref thread_id }) if thread_id == "a1"
    ));
    assert!(app.thread_store.thread_queue_paused.contains("a1"));
    let preview = app
        .thread_store
        .cancelling_threads
        .get("a1")
        .expect("cancelling_threads must record prompt preview");
    assert!(preview.chars().count() <= 32);
    assert!(preview.ends_with('…'), "long preview should truncate with ellipsis: {preview}");

    let notice = app.status_notice().expect("scoped cancelling notice expected");
    assert_eq!(notice.kind, StatusNoticeKind::Warning);
    assert!(notice.text.starts_with("Cancelling [Agent One]: "), "{notice:?}");
    assert!(notice.text.contains(preview), "{notice:?}");
    assert!(notice.expires_at.is_some(), "cancelling notice must have TTL");

    // Expiring toast clears the notice so it never stays stuck forever
    let expired = app.expire_toast_if_needed(Instant::now() + Duration::from_secs(11));
    assert!(expired);
    assert!(app.interaction.status_notice.is_none());
}

#[test]
fn reset_thread_session_clears_cancelling_threads() {
    let mut app = build_split_ready_app();
    app.thread_store
        .cancelling_threads
        .insert("a1".to_string(), "active prompt".to_string());
    app.execute_sidebar_command(":clear");
    assert!(!app.thread_store.cancelling_threads.contains_key("a1"));
}

#[test]
fn busy_composer_border_and_footer_render_ctrl_c_cancel_prompt_cue_and_turn_cancelled_marker() {
    let mut app = build_split_ready_app();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::UserTurnStarted {
            thread_id: "a1".to_string(),
            queue_id: None,
            user_node_id: "u1".to_string(),
            content: "Refactor parser module".to_string(),
            attachment_count: 0,
        },
    );
    app.thread_store
        .thread_turn_started_ms
        .insert("a1".to_string(), grein_tui::runner::now_epoch_ms().saturating_sub(1200));

    let mut term = Terminal::new(TestBackend::new(120, 28)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    let busy_screen = render_screen(&term);
    let busy_status_row = busy_screen.lines().last().unwrap_or("");
    assert!(busy_status_row.contains("Esc cancel"), "{busy_status_row}");
    assert!(busy_status_row.contains("Ctrl+C cancel"), "{busy_status_row}");
    assert!(
        busy_status_row.contains("Refactor parser module"),
        "expected prompt cue in busy footer:\n{busy_status_row}"
    );
    assert!(
        busy_screen.contains("● \"Refactor parser module\""),
        "expected prompt cue on busy composer top border:\n{busy_screen}"
    );
    assert!(
        busy_screen.contains("Enter queue · Ctrl+Enter steer · Ctrl+C cancel"),
        "expected Ctrl+C cancel on busy composer top border:\n{busy_screen}"
    );

    // Detailed hints also include Esc cancel, Ctrl+C cancel, and cue
    app.ui_prefs.chrome_visibility.compact_hints = false;
    draw_frame_mut(&mut term, &mut app).unwrap();
    let detailed_screen = render_screen(&term);
    let detailed_status_row = detailed_screen.lines().last().unwrap_or("");
    assert!(detailed_status_row.contains("Esc cancel"), "{detailed_status_row}");
    assert!(detailed_status_row.contains("Ctrl+C cancel"), "{detailed_status_row}");
    assert!(
        detailed_status_row.contains("Refactor parser module"),
        "expected prompt cue in detailed busy footer:\n{detailed_status_row}"
    );

    // TurnCancelled updates transcript and shows scoped toast with zero heavy cross
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCancelled {
            thread_id: "a1".to_string(),
            stop_reason: Some("cancelled".to_string()),
            billed_tokens: None,
        },
    );
    draw_frame_mut(&mut term, &mut app).unwrap();
    let cancelled_screen = render_screen(&term);
    assert!(
        cancelled_screen.contains("⊘ Cancelled"),
        "expected ⊘ Cancelled marker and toast:\n{cancelled_screen}"
    );
    assert!(
        cancelled_screen.contains("⊘ Cancelled [Agent One]"),
        "expected scoped cancel toast:\n{cancelled_screen}"
    );
    assert!(!cancelled_screen.contains('✖'), "{cancelled_screen}");

    // Ensure SidebarView import isn't flagged unused if we also check WorktreeDiff in unsplit Tree
    let _ = SidebarView::Grein;
    let _ = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    };
}
