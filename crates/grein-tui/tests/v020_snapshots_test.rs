use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::{
    ExecutionSpan, NodeId, SnapshotBackend, SnapshotDiffSummary, SnapshotId, SnapshotTrigger,
    SpanKind, SpanPhase, ThreadId, ThreadKind, WorkspaceSnapshot, DISABLED_STAGE_VIEWS_KEY,
    EXECUTION_SPAN_SCHEMA_VERSION,
};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use unicode_width::UnicodeWidthStr;

use grein_tui::app::{
    App, ArmedSnapshotAction, ArmedSnapshotActionKind, FocusedPane, OverlayModal, ThreadItem,
};
use grein_tui::engine_port::ThreadMeta;
use grein_tui::render::{
    render_app_mut, render_frame_with_color_support, render_with_color_support,
};
use grein_tui::split::SplitPaneKind;
use grein_tui::stage_views::StageViewId;

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        let mut x = 0u16;
        while x < buf.area.width {
            let sym = buf[(x, y)].symbol();
            out.push_str(sym);
            let w = UnicodeWidthStr::width(sym).max(1) as u16;
            x = x.saturating_add(w);
        }
        out.push('\n');
    }
    out
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn submit_composer(app: &mut App, text: &str) {
    app.interaction.focused_pane = FocusedPane::Composer;
    app.composer.input_buffer = text.to_string();
    app.composer.cursor_position = text.len();
    assert!(app.handle_key_event(key(KeyCode::Enter)));
}

#[allow(clippy::too_many_arguments)]
fn make_snapshot(
    thread_id: ThreadId,
    trigger: SnapshotTrigger,
    label: Option<&str>,
    tool_name: Option<&str>,
    tool_call_id: Option<&str>,
    turn_id: Option<&str>,
    pinned: bool,
    created_at_ms: i64,
) -> WorkspaceSnapshot {
    WorkspaceSnapshot {
        id: SnapshotId::new_v7(),
        thread_id,
        node_id: Some(NodeId::new_v7()),
        turn_id: turn_id.map(str::to_string),
        tool_call_id: tool_call_id.map(str::to_string),
        tool_name: tool_name.map(str::to_string),
        trigger,
        label: label.map(str::to_string),
        workspace_root: "/repo".to_string(),
        worktree_path: "/repo".to_string(),
        backend: SnapshotBackend::GitTree,
        git_ref: Some("refs/grein/snapshots/1".to_string()),
        commit_oid: Some("abc1234567".to_string()),
        tree_oid: Some("def8901234".to_string()),
        base_head_oid: Some("1112223".to_string()),
        base_branch: Some("feat/v020-snapshots".to_string()),
        shadow_path: None,
        files_changed: 2,
        insertions: 14,
        deletions: 3,
        pinned,
        created_at_ms,
    }
}

fn seed_two_agent_app() -> (App, ThreadId, ThreadId) {
    let mut app = App::new();
    let t1 = ThreadId::new_v7();
    let t2 = ThreadId::new_v7();
    let s1 = t1.to_string();
    let s2 = t2.to_string();
    app.thread_store.active_thread_id = s1.clone();
    app.thread_store.threads = vec![
        ThreadItem {
            id: s1.clone(),
            title: "Primary Agent".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: s2.clone(),
            title: "Pinned Agent".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
    ];
    for id in [&s1, &s2] {
        app.thread_store.thread_meta.insert(
            id.clone(),
            ThreadMeta {
                thread_id: id.clone(),
                kind: ThreadKind::Agent,
                ..ThreadMeta::default()
            },
        );
    }
    app.interaction.focused_pane = FocusedPane::Composer;
    (app, t1, t2)
}

#[test]
fn snapshots_and_checkpoint_commands_render_across_breakpoints_and_split_panes() {
    let (mut app, t1, t2) = seed_two_agent_app();
    let snaps = vec![
        make_snapshot(
            t1,
            SnapshotTrigger::TurnStart,
            Some("Turn 1 baseline"),
            None,
            None,
            Some("tr-1"),
            true,
            1_700_000_050_000,
        ),
        make_snapshot(
            t1,
            SnapshotTrigger::PreEdit,
            None,
            Some("write_file"),
            Some("call-1"),
            Some("tr-1"),
            false,
            1_700_000_040_000,
        ),
        make_snapshot(
            t1,
            SnapshotTrigger::Manual,
            Some("Manual save 日本語"),
            None,
            None,
            None,
            false,
            1_700_000_030_000,
        ),
        make_snapshot(
            t1,
            SnapshotTrigger::PreRestore,
            Some("Safety backup"),
            None,
            None,
            None,
            false,
            1_700_000_020_000,
        ),
        make_snapshot(
            t1,
            SnapshotTrigger::RaceFork,
            Some("Race fork point"),
            None,
            None,
            None,
            false,
            1_700_000_010_000,
        ),
    ];
    app.interaction
        .thread_snapshots
        .insert(t1.to_string(), snaps.clone());

    submit_composer(&mut app, "/:checkpoint quick-save");
    assert!(
        !app.pending_actions.is_empty(),
        "/:checkpoint must queue snapshot creation action"
    );
    let notice = app.interaction.status_notice.as_deref().unwrap_or("");
    assert!(!notice.contains("Unknown grein command"), "{notice}");
    app.pending_actions.clear();

    submit_composer(&mut app, "/:snapshots");
    assert!(app.is_snapshots_visible());
    assert!(app.is_focused_snapshots_active());
    assert_eq!(app.active_stage_view(), Some(StageViewId::Snapshots));
    assert_eq!(app.active_snapshots_list().len(), 5);

    // 120x36 full layout
    let mut term_120 = Terminal::new(TestBackend::new(120, 36)).unwrap();
    let mut out_120 = None;
    term_120
        .draw(|f| {
            out_120 = Some(render_frame_with_color_support(f, &app, true, false, None));
        })
        .unwrap();
    let out_120 = out_120.unwrap();
    let screen_120 = buffer_text(&term_120);
    assert!(screen_120.contains("SNAPSHOTS · TIMELINE"), "{screen_120}");
    assert!(screen_120.contains("Time-Travel Snapshots"), "{screen_120}");
    assert!(screen_120.contains("Turn"), "{screen_120}");
    assert!(screen_120.contains("Edit"), "{screen_120}");
    assert!(screen_120.contains("Manual"), "{screen_120}");
    assert!(screen_120.contains("Safety"), "{screen_120}");
    assert!(screen_120.contains("Fork"), "{screen_120}");
    assert!(screen_120.contains("📌"), "{screen_120}");
    assert!(screen_120.contains("+14 -3 (2f)"), "{screen_120}");
    assert!(!screen_120.contains('\u{2716}'));
    assert_eq!(out_120.snapshots_max_scroll, Some(0));
    assert_eq!(out_120.snapshots_hit_map.len(), 5);

    // 64x24 compact breakpoint
    let mut term_64 = Terminal::new(TestBackend::new(64, 24)).unwrap();
    term_64
        .draw(|f| render_with_color_support(f, &app, true))
        .unwrap();
    let screen_64 = buffer_text(&term_64);
    assert!(screen_64.contains("SNAPSHOTS · TIMELINE"), "{screen_64}");
    assert!(!screen_64.contains('\u{2716}'));

    // Split pane mounting on Stage alongside pinned pane
    app.split.pin_next_available(t2.to_string()).unwrap();
    app.split.sync_active_selection(t1.to_string());
    let mut split_term = Terminal::new(TestBackend::new(120, 36)).unwrap();
    let mut split_out = None;
    split_term
        .draw(|f| {
            split_out = Some(render_frame_with_color_support(f, &app, true, false, None));
        })
        .unwrap();
    let split_out = split_out.unwrap();
    let split_screen = buffer_text(&split_term);
    assert!(
        split_screen.contains("SNAPSHOTS · TIMELINE"),
        "{split_screen}"
    );
    assert!(!split_screen.contains('\u{2716}'));
    let panes = split_out.split_rendered_panes.expect("split panes");
    assert!(
        panes
            .iter()
            .any(|p| p.kind == SplitPaneKind::StageView(StageViewId::Snapshots)),
        "Stage slot must mount StageViewId::Snapshots"
    );

    // Closing via palette/:snapshots close resets snapshots_max_scroll to None
    assert!(app.execute_slash_command("/snapshots close", true));
    assert!(!app.is_snapshots_visible());
    let mut closed_out = None;
    term_120
        .draw(|f| {
            closed_out = Some(render_frame_with_color_support(f, &app, true, false, None));
        })
        .unwrap();
    let closed_out = closed_out.unwrap();
    assert_eq!(closed_out.snapshots_max_scroll, None);
    assert!(closed_out.snapshots_hit_map.is_empty());
}

#[test]
fn snapshots_inline_diff_arming_strips_and_stage_view_prefs_opt_out() {
    let (mut app, t1, _t2) = seed_two_agent_app();
    let snap = make_snapshot(
        t1,
        SnapshotTrigger::Manual,
        Some("Before migration"),
        None,
        None,
        None,
        false,
        1_700_000_000_000,
    );
    let snap_id = snap.id;
    app.interaction
        .thread_snapshots
        .insert(t1.to_string(), vec![snap]);

    // StageViewPrefs "snapshots" opt-out blocks opening
    let mut ui = BTreeMap::new();
    ui.insert(
        DISABLED_STAGE_VIEWS_KEY.to_string(),
        "snapshots".to_string(),
    );
    app.sync_stage_views_from_ui_prefs(&ui);
    assert!(!app
        .interaction
        .stage_views
        .is_enabled(StageViewId::Snapshots));
    submit_composer(&mut app, "/:snapshots");
    assert!(!app.is_snapshots_visible());

    // Re-enable -> opens
    ui.insert(DISABLED_STAGE_VIEWS_KEY.to_string(), String::new());
    app.sync_stage_views_from_ui_prefs(&ui);
    assert!(app
        .interaction
        .stage_views
        .is_enabled(StageViewId::Snapshots));
    submit_composer(&mut app, "/:snapshots");
    assert!(app.is_snapshots_visible());

    let mut term = Terminal::new(TestBackend::new(110, 30)).unwrap();

    if let Some(ref mut tl) = app.interaction.snapshots_timeline {
        tl.show_diff = true;
        tl.diff_loading = Some(snap_id);
    }
    term.draw(|f| render_with_color_support(f, &app, true))
        .unwrap();
    assert!(buffer_text(&term).contains("Loading snapshot diff"));

    if let Some(ref mut tl) = app.interaction.snapshots_timeline {
        tl.diff_loading = None;
        tl.diff_preview = Some(SnapshotDiffSummary {
            snapshot_id: snap_id,
            compare_to_snapshot_id: None,
            files_changed: 0,
            insertions: 0,
            deletions: 0,
            diff_text: String::new(),
            truncated: false,
        });
    }
    term.draw(|f| render_with_color_support(f, &app, true))
        .unwrap();
    assert!(
        buffer_text(&term).contains("Identical to live workspace (no changes since this snapshot)")
    );

    if let Some(ref mut tl) = app.interaction.snapshots_timeline {
        tl.diff_preview = Some(SnapshotDiffSummary {
            snapshot_id: snap_id,
            compare_to_snapshot_id: None,
            files_changed: 1,
            insertions: 2,
            deletions: 1,
            diff_text: "@@ -1,2 +1,3 @@\n-old row\n+new row\n+second row".to_string(),
            truncated: false,
        });
    }
    term.draw(|f| render_with_color_support(f, &app, true))
        .unwrap();
    let diff_screen = buffer_text(&term);
    assert!(diff_screen.contains("@@ -1,2 +1,3 @@"), "{diff_screen}");
    assert!(diff_screen.contains("+new row"), "{diff_screen}");
    assert!(diff_screen.contains("-old row"), "{diff_screen}");

    for (kind, expected) in [
        (
            ArmedSnapshotActionKind::RewindAndFork,
            "Confirm Rewind & Fork",
        ),
        (
            ArmedSnapshotActionKind::RestoreFilesOnly,
            "Confirm In-Place Restore (saves safety checkpoint)?",
        ),
        (
            ArmedSnapshotActionKind::RestoreWithConversation,
            "Confirm Restore Files + Conversation?",
        ),
    ] {
        if let Some(ref mut tl) = app.interaction.snapshots_timeline {
            tl.armed_action = Some(ArmedSnapshotAction {
                snapshot_id: snap_id,
                kind,
            });
        }
        term.draw(|f| render_with_color_support(f, &app, true))
            .unwrap();
        let armed_screen = buffer_text(&term);
        assert!(armed_screen.contains(expected), "{armed_screen}");
        assert!(
            armed_screen.contains("[y] Yes / [n] Cancel"),
            "{armed_screen}"
        );
        assert!(!armed_screen.contains('\u{2716}'));
    }

    // Disabling via StageViewPrefs auto-closes visible timeline
    ui.insert(
        DISABLED_STAGE_VIEWS_KEY.to_string(),
        "snapshots".to_string(),
    );
    app.sync_stage_views_from_ui_prefs(&ui);
    assert!(!app.is_snapshots_visible());
}

#[test]
fn inspect_trace_renders_checkpoint_badges_and_handles_fork_and_timeline_keys() {
    let (mut app, t1, _t2) = seed_two_agent_app();
    let t1_str = t1.to_string();
    let turn_snap = make_snapshot(
        t1,
        SnapshotTrigger::TurnStart,
        Some("Turn baseline"),
        None,
        None,
        Some("tr-1"),
        false,
        1_000,
    );
    let tool_snap = make_snapshot(
        t1,
        SnapshotTrigger::PreEdit,
        None,
        Some("Edit"),
        Some("call-edit-1"),
        Some("tr-1"),
        false,
        1_200,
    );
    app.interaction
        .thread_snapshots
        .insert(t1_str.clone(), vec![turn_snap.clone(), tool_snap.clone()]);

    let turn_span = ExecutionSpan {
        schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
        trace_id: "tr-1".to_string(),
        span_id: "s-1".to_string(),
        parent_span_id: None,
        thread_id: t1_str.clone(),
        kind: SpanKind::Turn,
        name: "turn".to_string(),
        phase: SpanPhase::Completed,
        started_at_ms: 1_000,
        ended_at_ms: Some(3_000),
        input_tokens: Some(300),
        output_tokens: Some(90),
        summary: None,
        detail: None,
        file_paths: Vec::new(),
        exit_code: None,
        error: None,
    };
    let tool_span = ExecutionSpan {
        schema_version: EXECUTION_SPAN_SCHEMA_VERSION.to_string(),
        trace_id: "tr-1".to_string(),
        span_id: "call-edit-1".to_string(),
        parent_span_id: Some("s-1".to_string()),
        thread_id: t1_str.clone(),
        kind: SpanKind::Tool,
        name: "Edit".to_string(),
        phase: SpanPhase::Completed,
        started_at_ms: 1_200,
        ended_at_ms: Some(2_500),
        input_tokens: None,
        output_tokens: None,
        summary: Some("src/lib.rs".to_string()),
        detail: Some("updated src/lib.rs".to_string()),
        file_paths: Vec::new(),
        exit_code: None,
        error: None,
    };

    assert_eq!(
        app.find_snapshot_for_trace_row(&t1_str, "tr-1", None)
            .map(|s| s.id),
        Some(turn_snap.id)
    );
    assert_eq!(
        app.find_snapshot_for_trace_row(&t1_str, "tr-1", Some("call-edit-1"))
            .map(|s| s.id),
        Some(tool_snap.id)
    );

    app.open_trace_inspector(&t1_str);
    app.apply_execution_spans_loaded(&t1_str, vec![turn_span, tool_span]);
    app.pending_actions.clear();

    let mut term = Terminal::new(TestBackend::new(120, 26)).unwrap();
    term.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let trace_screen = buffer_text(&term);
    assert!(trace_screen.contains("· ⟲"), "{trace_screen}");
    assert!(trace_screen.contains("f fork · s snaps"), "{trace_screen}");
    assert!(!trace_screen.contains('\u{2716}'));

    // Move to tool span and open drilldown card
    assert!(app.handle_key_event(key(KeyCode::Down)));
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    term.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let card_screen = buffer_text(&term);
    assert!(card_screen.contains("Checkpoint:"), "{card_screen}");
    assert!(
        card_screen.contains("[f] fork · [s] timeline"),
        "{card_screen}"
    );
    assert!(!card_screen.contains('\u{2716}'));

    // Pressing 'f' in INSPECT · TRACE forks from attached tool snapshot (even with bare span_id)
    assert!(app.handle_key_event(key(KeyCode::Char('f'))));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(grein_tui::app::AppAction::RewindAndForkSnapshot {
            snapshot_id: tool_snap.id,
            title: None,
        })
    );

    // Pressing 's' in INSPECT · TRACE opens SNAPSHOTS · TIMELINE
    assert!(app.handle_key_event(key(KeyCode::Char('s'))));
    assert!(!app.is_trace_inspector_visible());
    assert!(app.is_snapshots_visible());
}

#[test]
fn split_snapshots_mouse_click_and_scroll_operate_in_stage_pane() {
    let (mut app, t1, t2) = seed_two_agent_app();
    let snaps: Vec<WorkspaceSnapshot> = (0..12)
        .map(|i| {
            make_snapshot(
                t1,
                SnapshotTrigger::Manual,
                Some(&format!("Checkpoint #{i}")),
                None,
                None,
                None,
                i == 0,
                1_700_000_000_000 + (i as i64) * 1_000,
            )
        })
        .collect();
    app.interaction
        .thread_snapshots
        .insert(t1.to_string(), snaps.clone());
    app.split.pin_next_available(t2.to_string()).unwrap();
    app.split.sync_active_selection(t1.to_string());

    submit_composer(&mut app, "/:snapshots");
    assert!(app.is_snapshots_visible());

    // Short terminal height forces scrolling across 12 rows
    let mut term = Terminal::new(TestBackend::new(100, 14)).unwrap();
    term.draw(|f| render_app_mut(f, &mut app)).unwrap();

    let panes = app.split.rendered_panes.clone();
    let stage_pane = panes
        .iter()
        .find(|p| p.kind == SplitPaneKind::StageView(StageViewId::Snapshots))
        .expect("Snapshots Stage pane");
    let stage_inner = stage_pane.content_inner.expect("stage inner");

    let hit_row_1 = app
        .interaction
        .snapshots_timeline
        .as_ref()
        .and_then(|tl| tl.hit_map.get(1).cloned())
        .expect("second hit row");
    assert!(
        app.interaction
            .snapshots_timeline
            .as_ref()
            .unwrap()
            .max_scroll
            > 0
    );

    // Click second visible row in Stage pane
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: stage_inner.x + 2,
        row: hit_row_1.screen_y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(
        app.interaction
            .snapshots_timeline
            .as_ref()
            .and_then(|tl| tl.selected_snapshot_id),
        Some(hit_row_1.snapshot_id)
    );

    // Scroll down in Stage pane
    let scroll_before = app
        .interaction
        .snapshots_timeline
        .as_ref()
        .unwrap()
        .scroll_y;
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: stage_inner.x + 2,
        row: stage_inner.y + 2,
        modifiers: KeyModifiers::NONE,
    }));
    let scroll_after = app
        .interaction
        .snapshots_timeline
        .as_ref()
        .unwrap()
        .scroll_y;
    assert!(
        scroll_after > scroll_before,
        "expected wheel scroll down in Stage pane to advance scroll_y ({scroll_before} -> {scroll_after})"
    );
}

#[test]
fn help_modal_preserves_110x30_zero_scroll_80x12_model_parity_and_snapshots_search() {
    let mut app = App::new();
    app.modals.active = Some(OverlayModal::Help(Default::default()));

    let mut term_110 = Terminal::new(TestBackend::new(110, 30)).unwrap();
    let mut out_110 = None;
    term_110
        .draw(|f| {
            out_110 = Some(render_frame_with_color_support(f, &app, true, false, None));
        })
        .unwrap();
    let out_110 = out_110.unwrap();
    let screen_110 = buffer_text(&term_110);
    assert_eq!(out_110.help_max_scroll, 0, "{screen_110}");
    assert!(screen_110.contains("/:snapshots"), "{screen_110}");
    assert!(screen_110.contains("/:checkpoint"), "{screen_110}");
    assert!(screen_110.contains("/:quit"), "{screen_110}");

    // 80x12 parity: 22 j presses still reveal /:model
    let mut term_80 = Terminal::new(TestBackend::new(80, 12)).unwrap();
    term_80.draw(|f| render_app_mut(f, &mut app)).unwrap();
    for _ in 0..22 {
        assert!(app.handle_key_event(key(KeyCode::Char('j'))));
    }
    term_80.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let screen_80 = buffer_text(&term_80);
    assert!(screen_80.contains("/:model"), "{screen_80}");

    // Fuzzy search matches "snapshots" and "rewind"
    assert!(app.handle_key_event(key(KeyCode::Char('/'))));
    for ch in "rewind".chars() {
        assert!(app.handle_key_event(key(KeyCode::Char(ch))));
    }
    term_110.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let filtered = buffer_text(&term_110);
    assert!(filtered.contains("/:snapshots"), "{filtered}");
}

#[test]
fn snapshots_pin_snaps_alias_paste_block_and_unbound_key_consumption() {
    let (mut app, t1, _t2) = seed_two_agent_app();
    let snap = make_snapshot(
        t1,
        SnapshotTrigger::Manual,
        Some("Pin target"),
        None,
        None,
        None,
        false,
        1_700_000_000_000,
    );
    let snap_id = snap.id;
    app.interaction
        .thread_snapshots
        .insert(t1.to_string(), vec![snap]);

    submit_composer(&mut app, "/:snaps");
    assert!(app.is_snapshots_visible());
    app.pending_actions.clear();

    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(grein_tui::app::AppAction::SetSnapshotPinned {
            thread_id: t1.to_string(),
            snapshot_id: snap_id,
            pinned: true,
        })
    );
    app.apply_snapshot_pin_updated(&t1.to_string(), snap_id, true);
    assert!(app.snapshots_for_thread(&t1.to_string())[0].pinned);

    assert!(app.handle_key_event(key(KeyCode::Char('z'))));
    assert!(app.composer.input_buffer.is_empty());
    assert!(app.handle_paste_event("blocked"));
    assert!(app.composer.input_buffer.is_empty());
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Snapshots timeline is read-only — press Esc to return")
    );
}

#[test]
fn snapshot_diff_stale_responses_empty_tab_scroll_and_error_pair_regressions() {
    use grein_tui::app::{AppAction, SnapshotDiffMode};

    let (mut app, t1, _t2) = seed_two_agent_app();

    // Tab on empty timeline must not open diff box
    submit_composer(&mut app, "/:snaps");
    assert!(app.is_snapshots_visible());
    assert!(app.handle_key_event(key(KeyCode::Tab)));
    assert!(
        !app.interaction
            .snapshots_timeline
            .as_ref()
            .unwrap()
            .show_diff
    );
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("No snapshot selected")
    );

    let s0 = make_snapshot(
        t1,
        SnapshotTrigger::TurnStart,
        Some("s0"),
        None,
        None,
        None,
        false,
        100,
    );
    let s1 = make_snapshot(
        t1,
        SnapshotTrigger::PreEdit,
        Some("s1"),
        None,
        None,
        None,
        false,
        200,
    );
    let s2 = make_snapshot(
        t1,
        SnapshotTrigger::Manual,
        Some("s2"),
        None,
        None,
        None,
        false,
        300,
    );
    app.apply_snapshots_loaded(&t1.to_string(), vec![s2.clone(), s1.clone(), s0.clone()]);
    app.pending_actions.clear();

    // Move to s1, press 'd' (VsLive request req_a), then press Tab (VsPrevious request req_b)
    assert!(app.handle_key_event(key(KeyCode::Down)));
    assert_eq!(
        app.interaction
            .snapshots_timeline
            .as_ref()
            .unwrap()
            .selected_snapshot_id,
        Some(s1.id)
    );
    assert!(app.handle_key_event(key(KeyCode::Char('d'))));
    let req_a = match app.pending_actions.pop_front() {
        Some(AppAction::PreviewSnapshotDiff {
            snapshot_id,
            compare_to,
            request_id,
        }) => {
            assert_eq!(snapshot_id, s1.id);
            assert_eq!(compare_to, None);
            request_id
        }
        other => panic!("expected PreviewSnapshotDiff req_a, got {other:?}"),
    };
    assert!(app.handle_key_event(key(KeyCode::Tab)));
    assert_eq!(
        app.interaction
            .snapshots_timeline
            .as_ref()
            .unwrap()
            .diff_mode,
        SnapshotDiffMode::VsPrevious
    );
    let req_b = match app.pending_actions.pop_front() {
        Some(AppAction::PreviewSnapshotDiff {
            snapshot_id,
            compare_to,
            request_id,
        }) => {
            assert_eq!(snapshot_id, s0.id);
            assert_eq!(compare_to, Some(s1.id));
            request_id
        }
        other => panic!("expected PreviewSnapshotDiff req_b, got {other:?}"),
    };
    assert_ne!(req_a, req_b);

    // Stale VsLive response & failure for req_a must be ignored completely (no notice, no wipe)
    app.interaction.status_notice = None;
    app.apply_snapshot_diff_loaded_for_request(
        SnapshotDiffSummary {
            snapshot_id: s1.id,
            compare_to_snapshot_id: None,
            files_changed: 1,
            insertions: 1,
            deletions: 0,
            diff_text: "+stale".to_string(),
            truncated: false,
        },
        Some(req_a),
    );
    app.apply_snapshot_diff_failed_for_request(s1.id, None, Some(req_a), "stale boom");
    assert!(app.interaction.status_notice.is_none());
    {
        let tl = app.interaction.snapshots_timeline.as_ref().unwrap();
        assert_eq!(tl.diff_in_flight_request_id, Some(req_b));
        assert!(tl.diff_preview.is_none());
        assert!(tl.diff_error.is_none());
    }

    // Matching failure records diff_error_pair; pruning s0 clears error and shifts cleanly
    app.apply_snapshot_diff_failed_for_request(s0.id, Some(s1.id), Some(req_b), "io err");
    assert_eq!(
        app.interaction
            .snapshots_timeline
            .as_ref()
            .unwrap()
            .diff_error_pair,
        Some((s0.id, Some(s1.id)))
    );
    app.pending_actions.clear();
    app.apply_snapshots_pruned(&t1.to_string(), &[s0.id]);
    assert!(app
        .interaction
        .snapshots_timeline
        .as_ref()
        .unwrap()
        .diff_error
        .is_none());
    assert!(app
        .interaction
        .snapshots_timeline
        .as_ref()
        .unwrap()
        .diff_error_pair
        .is_none());

    // Pre-restore response ignored after invalidate_snapshots_diff_after_restore
    assert!(app.handle_key_event(key(KeyCode::Tab)));
    let req_pre = match app.pending_actions.pop_front() {
        Some(AppAction::PreviewSnapshotDiff { request_id, .. }) => request_id,
        other => panic!("expected PreviewSnapshotDiff req_pre, got {other:?}"),
    };
    app.invalidate_snapshots_diff_after_restore(&t1.to_string());
    let req_post = match app.pending_actions.pop_front() {
        Some(AppAction::PreviewSnapshotDiff { request_id, .. }) => request_id,
        other => panic!("expected PreviewSnapshotDiff req_post, got {other:?}"),
    };
    app.apply_snapshot_diff_loaded_for_request(
        SnapshotDiffSummary {
            snapshot_id: s1.id,
            compare_to_snapshot_id: None,
            files_changed: 1,
            insertions: 1,
            deletions: 0,
            diff_text: "+pre-restore".to_string(),
            truncated: false,
        },
        Some(req_pre),
    );
    assert!(app
        .interaction
        .snapshots_timeline
        .as_ref()
        .unwrap()
        .diff_preview
        .is_none());

    // Newly loaded longer diff recomputes diff_max_scroll immediately when viewport height is cached
    app.apply_snapshots_layout(Some(2), 0, Vec::new(), Some(0), Some(0), Some(3));
    app.apply_snapshot_diff_loaded_for_request(
        SnapshotDiffSummary {
            snapshot_id: s1.id,
            compare_to_snapshot_id: None,
            files_changed: 1,
            insertions: 10,
            deletions: 0,
            diff_text: (0..10)
                .map(|i| format!("+line{i}"))
                .collect::<Vec<_>>()
                .join("\n"),
            truncated: false,
        },
        Some(req_post),
    );
    assert_eq!(
        app.interaction
            .snapshots_timeline
            .as_ref()
            .unwrap()
            .diff_max_scroll,
        7
    );
    app.scroll_snapshots_timeline_down(5);
    assert_eq!(
        app.interaction
            .snapshots_timeline
            .as_ref()
            .unwrap()
            .diff_scroll_y,
        5
    );

    // Collapsed diff box routes scroll to list instead of hidden diff buffer
    app.apply_snapshots_layout(Some(2), 0, Vec::new(), None, None, None);
    assert!(
        app.interaction
            .snapshots_timeline
            .as_ref()
            .unwrap()
            .diff_box_collapsed
    );
    app.scroll_snapshots_timeline_down(1);
    assert_eq!(
        app.interaction
            .snapshots_timeline
            .as_ref()
            .unwrap()
            .scroll_y,
        1
    );

    // Close and reopen timeline: request_id remains globally monotonic and rejects stale responses
    app.exit_snapshots_timeline();
    submit_composer(&mut app, "/:snaps");
    app.pending_actions.clear();
    assert!(app.handle_key_event(key(KeyCode::Char('d'))));
    let req_reopen = match app.pending_actions.pop_front() {
        Some(AppAction::PreviewSnapshotDiff { request_id, .. }) => request_id,
        other => panic!("expected PreviewSnapshotDiff req_reopen, got {other:?}"),
    };
    assert!(req_reopen > req_post);
    app.interaction.status_notice = None;
    app.apply_snapshot_diff_loaded_for_request(
        SnapshotDiffSummary {
            snapshot_id: s1.id,
            compare_to_snapshot_id: None,
            files_changed: 1,
            insertions: 1,
            deletions: 0,
            diff_text: "+stale-session".to_string(),
            truncated: false,
        },
        Some(req_post),
    );
    app.apply_snapshot_diff_failed_for_request(s1.id, None, Some(req_post), "stale-err");
    assert!(app.interaction.status_notice.is_none());
    let tl = app.interaction.snapshots_timeline.as_ref().unwrap();
    assert_eq!(tl.diff_in_flight_request_id, Some(req_reopen));
    assert!(tl.diff_preview.is_none());
    assert!(tl.diff_error.is_none());
}
