use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use grein_core::ThreadKind;
use grein_tui::app::{App, AppAction, FocusedPane};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, HydratedTurn, ProfileSummary, PtyCell, PtyScreenSnapshot,
    SubagentSnapshot, SubagentStatus, ThreadMeta, TuiEngineEvent,
};
use grein_tui::runner::{
    apply_engine_event, apply_hydrated_session, draw_frame_mut, handle_event, rebuild_tree_nodes,
};
use grein_tui::split::SlotId;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn make_meta(id: &str, parent: Option<&str>, kind: ThreadKind) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        parent_thread_id: parent.map(str::to_string),
        kind,
        cwd: (kind == ThreadKind::Terminal).then(|| "/tmp".to_string()),
        ..ThreadMeta::default()
    }
}

fn make_snapshot(lines: &[&str], rows: u16, cols: u16) -> PtyScreenSnapshot {
    let mut cells = vec![vec![PtyCell::default(); cols as usize]; rows as usize];
    for (r, line) in lines.iter().enumerate() {
        if r >= rows as usize {
            break;
        }
        for (c, ch) in line.chars().enumerate() {
            if c >= cols as usize {
                break;
            }
            cells[r][c] = PtyCell {
                contents: ch.to_string(),
                ..PtyCell::default()
            };
        }
    }
    PtyScreenSnapshot {
        rows,
        cols,
        cells,
        ..PtyScreenSnapshot::default()
    }
}

fn render_rect(terminal: &Terminal<TestBackend>, area: Rect) -> String {
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in area.y..(area.y + area.height).min(buf.area.height) {
        for x in area.x..(area.x + area.width).min(buf.area.width) {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn build_split_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "g1".to_string(),
                    title: "Workspace".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a1".to_string(),
                    title: "Agent Alpha".to_string(),
                    turns: vec![HydratedTurn {
                        id: "t1".to_string(),
                        role: "assistant".to_string(),
                        content: "Alpha ready".to_string(),
                    }],
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a2".to_string(),
                    title: "Agent Beta".to_string(),
                    turns: vec![HydratedTurn {
                        id: "t2".to_string(),
                        role: "assistant".to_string(),
                        content: "Beta ready".to_string(),
                    }],
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a3".to_string(),
                    title: "Agent Gamma".to_string(),
                    turns: vec![HydratedTurn {
                        id: "t3".to_string(),
                        role: "assistant".to_string(),
                        content: "Gamma ready".to_string(),
                    }],
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "s1".to_string(),
                    title: "Shell One".to_string(),
                    ..HydratedThread::default()
                },
            ],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![
                make_meta("g1", None, ThreadKind::Group),
                make_meta("a1", Some("g1"), ThreadKind::Agent),
                make_meta("a2", Some("g1"), ThreadKind::Agent),
                make_meta("a3", None, ThreadKind::Agent),
                make_meta("s1", Some("g1"), ThreadKind::Terminal),
            ],
        },
    );
    rebuild_tree_nodes(&mut app);
    app
}

fn push_subagent(app: &mut App, thread_id: &str, id: &str, role: &str, activity: &str) {
    apply_engine_event(
        app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: thread_id.to_string(),
            subagent: SubagentSnapshot {
                id: id.to_string(),
                role: role.to_string(),
                agent_type: "research".to_string(),
                model: Some("sonnet".to_string()),
                activity: Some(activity.to_string()),
                status: SubagentStatus::Running,
                started_at_ms: 0,
                completed_at_ms: None,
            },
        },
    );
}

#[test]
fn split_renders_per_pane_subagents_even_when_focus_is_on_manage_group_shell_or_other_agent() {
    let mut app = build_split_app();
    app.ui_prefs.chrome_visibility.show_subagents = true;
    app.execute_sidebar_command(":pin a1 1");
    app.execute_sidebar_command(":pin s1 2");
    app.request_activate_thread("a2", true);

    push_subagent(&mut app, "a1", "sa-a1", "AlphaWorker", "reading alpha.rs");
    push_subagent(&mut app, "a2", "sa-a2", "BetaWorker", "running tests");

    let mut term = Terminal::new(TestBackend::new(140, 32)).unwrap();

    // 1. Focus is on a2 -> BOTH a1 (pinned unfocused) AND a2 (focused) render their own subagent strips!
    draw_frame_mut(&mut term, &mut app).unwrap();
    let a1_hit = app
        .split
        .hit_for_slot(app.split.slot_for_thread("a1").unwrap())
        .unwrap()
        .clone();
    let a2_hit = app
        .split
        .hit_for_slot(app.split.slot_for_thread("a2").unwrap())
        .unwrap()
        .clone();
    let a1_text = render_rect(&term, a1_hit.outer_rect);
    let a2_text = render_rect(&term, a2_hit.outer_rect);
    assert!(
        a1_text.contains("AlphaWorker"),
        "pinned a1 must render AlphaWorker:\n{a1_text}"
    );
    assert!(
        !a1_text.contains("BetaWorker"),
        "a1 must not show a2's subagent:\n{a1_text}"
    );
    assert!(
        a2_text.contains("BetaWorker"),
        "stage a2 must render BetaWorker:\n{a2_text}"
    );
    assert!(
        !a2_text.contains("AlphaWorker"),
        "a2 must not show a1's subagent:\n{a2_text}"
    );

    // 2. Focus is on Shell s1 -> both a1 and a2 still render their subagents!
    assert!(app.focus_split_slot(app.split.slot_for_thread("s1").unwrap()));
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);
    draw_frame_mut(&mut term, &mut app).unwrap();
    let a1_hit_shell = app
        .split
        .hit_for_slot(app.split.slot_for_thread("a1").unwrap())
        .unwrap()
        .clone();
    let a2_hit_shell = app
        .split
        .hit_for_slot(app.split.slot_for_thread("a2").unwrap())
        .unwrap()
        .clone();
    let a1_text_shell = render_rect(&term, a1_hit_shell.outer_rect);
    let a2_text_shell = render_rect(&term, a2_hit_shell.outer_rect);
    assert!(a1_text_shell.contains("AlphaWorker"), "{a1_text_shell}");
    assert!(a2_text_shell.contains("BetaWorker"), "{a2_text_shell}");

    // 3. Focus is on MANAGE / Tree with Group g1 active -> pinned a1 STILL renders AlphaWorker!
    app.request_activate_thread("g1", false);
    app.set_focus(FocusedPane::Tree);
    draw_frame_mut(&mut term, &mut app).unwrap();
    let a1_hit_group = app
        .split
        .hit_for_slot(app.split.slot_for_thread("a1").unwrap())
        .unwrap()
        .clone();
    let a1_text_group = render_rect(&term, a1_hit_group.outer_rect);
    assert!(
        a1_text_group.contains("AlphaWorker"),
        "pinned a1 must still render subagent when Group is active in MANAGE:\n{a1_text_group}"
    );
}

#[test]
fn split_tight_height_renders_compact_subagent_badge_and_guards_composer_under_6_rows() {
    let mut app = build_split_app();
    app.ui_prefs.chrome_visibility.show_subagents = true;
    app.execute_sidebar_command(":pin a1 1");
    app.execute_sidebar_command(":pin a2 2");
    app.request_activate_thread("a3", true);
    push_subagent(&mut app, "a1", "sa-1", "TightWorker", "scanning");
    push_subagent(&mut app, "a3", "sa-3", "TinyStageWorker", "thinking");

    // 1+2 layout on height 12 -> main_area = 11 -> right stacked panes have height 5 & 6!
    let mut term = Terminal::new(TestBackend::new(120, 12)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();

    let a3_hit = app
        .split
        .hit_for_slot(app.split.slot_for_thread("a3").unwrap())
        .unwrap()
        .clone();
    let a3_text = render_rect(&term, a3_hit.outer_rect);
    // At height <= 6, full 3-row Subagents strip cannot fit, so compact inline badge must remain visible!
    assert!(
        a3_text.contains("1 sub"),
        "tight split pane must show compact subagent badge instead of hiding subagents:\n{a3_text}"
    );
    // Pane must still have usable transcript content (no panic / zero-height crash)
    assert!(
        a3_hit.content_inner.is_some_and(|r| r.height >= 1),
        "tight pane must preserve readable transcript area: {a3_hit:?}"
    );

    // Extremely tight height 10 -> right stacked panes have height < 6 with composer owned
    let mut tiny_term = Terminal::new(TestBackend::new(120, 10)).unwrap();
    draw_frame_mut(&mut tiny_term, &mut app).unwrap();
    let a3_tiny = app
        .split
        .hit_for_slot(app.split.slot_for_thread("a3").unwrap())
        .unwrap()
        .clone();
    assert!(a3_tiny.composer_inner.is_none());
    assert!(a3_tiny.content_inner.is_some_and(|r| r.height >= 1));
    let a3_tiny_text = render_rect(&tiny_term, a3_tiny.outer_rect);
    assert!(a3_tiny_text.contains("1 sub"), "{a3_tiny_text}");

    // Decoupled footer toggle: show_subagents=false keeps split border "1 sub" badge when show_footer_subagents=true;
    // turning show_footer_subagents=false hides both the split border badge and the global footer badge.
    app.ui_prefs.chrome_visibility.show_subagents = false;
    draw_frame_mut(&mut term, &mut app).unwrap();
    let a3_strip_off = render_rect(&term, a3_hit.outer_rect);
    assert!(a3_strip_off.contains("1 sub"), "{a3_strip_off}");
    let status_strip_off = render_rect(&term, Rect::new(0, 11, 120, 1));
    assert!(
        status_strip_off.contains("2 active subagents"),
        "{status_strip_off}"
    );

    app.ui_prefs.chrome_visibility.show_footer_subagents = false;
    draw_frame_mut(&mut term, &mut app).unwrap();
    let a3_footer_off = render_rect(&term, a3_hit.outer_rect);
    assert!(!a3_footer_off.contains("1 sub"), "{a3_footer_off}");
    let status_footer_off = render_rect(&term, Rect::new(0, 11, 120, 1));
    assert!(
        !status_footer_off.contains("subagent"),
        "{status_footer_off}"
    );
}

#[test]
fn split_pty_resize_and_transcript_inner_width_stay_synced_with_per_pane_subagents() {
    let mut app = build_split_app();
    app.ui_prefs.chrome_visibility.show_subagents = true;
    app.execute_sidebar_command(":pin a1 1");
    app.request_activate_thread("s1", true);
    app.thread_store
        .pty_screens
        .insert("s1".to_string(), make_snapshot(&["ready"], 24, 40));

    let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    let s1_inner_before = app
        .split
        .hit_for_slot(app.split.slot_for_thread("s1").unwrap())
        .unwrap()
        .content_inner
        .unwrap();

    // Add subagents to pinned a1, then trigger Resize -> height must match s1_inner_before (no outer strip theft)
    // and PTY cols must stay synced with the rendered split pane after dynamic sidebar adjustment.
    push_subagent(&mut app, "a1", "sa-1", "Worker", "busy");
    app.pending_actions.clear();
    handle_event(&mut app, Event::Resize(120, 30)).unwrap();
    let resized_s1 = app.pending_actions.iter().find_map(|a| match a {
        AppAction::PtyResize {
            thread_id,
            rows,
            cols,
        } if thread_id == "s1" => Some((*rows, *cols)),
        _ => None,
    });
    draw_frame_mut(&mut term, &mut app).unwrap();
    let s1_inner_after = app
        .split
        .hit_for_slot(app.split.slot_for_thread("s1").unwrap())
        .unwrap()
        .content_inner
        .unwrap();
    assert_eq!(s1_inner_after.height, s1_inner_before.height);
    if let Some((rows, cols)) = resized_s1 {
        assert_eq!((rows, cols), (s1_inner_after.height, s1_inner_after.width));
    } else {
        assert_eq!(
            app.thread_store.last_pty_sizes.get("s1").copied(),
            Some((s1_inner_after.height, s1_inner_after.width))
        );
    }

    // Focus a1 -> current_transcript_inner_width must return split pane width even after rendered_panes is cleared
    assert!(app.focus_split_slot(app.split.slot_for_thread("a1").unwrap()));
    draw_frame_mut(&mut term, &mut app).unwrap();
    let a1_inner_w = app
        .split
        .hit_for_slot(app.split.slot_for_thread("a1").unwrap())
        .unwrap()
        .content_inner
        .unwrap()
        .width as usize;
    assert_eq!(app.current_transcript_inner_width(), a1_inner_w);
    app.split.rendered_panes.clear();
    assert_eq!(app.current_transcript_inner_width(), a1_inner_w);
}

#[test]
fn split_focus_sync_respects_deferred_activation_unpin_without_stage_and_tree_exit() {
    let mut app = build_split_app();
    // Configure a guarded profile on a2 so request_activate_thread("a2", true) opens ProfileEnterConfirm and returns false
    app.set_profiles(vec![
        ProfileSummary {
            name: "default".to_string(),
            is_default: true,
            ..ProfileSummary::default()
        },
        ProfileSummary {
            name: "prod".to_string(),
            prompt_on_enter: true,
            ..ProfileSummary::default()
        },
    ]);
    if let Some(meta) = app.thread_store.thread_meta.get_mut("a2") {
        meta.profile_id = Some("prod".to_string());
    }

    app.execute_sidebar_command(":pin a2 1");
    // Bypass modal just for setup by putting a1 back active
    app.modals.clear_all_permissions_and_modals();
    app.switch_thread("a1");
    app.set_focus(FocusedPane::Composer);
    assert_eq!(app.active_thread_id(), "a1");
    assert_eq!(app.split.focused_pane, SlotId::Slot2);

    let mut term = Terminal::new(TestBackend::new(120, 28)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    let a2_hit = app.split.hit_for_slot(SlotId::Slot1).unwrap().clone();
    let a2_inner = a2_hit.content_inner.unwrap();

    // Clicking a2 triggers ProfileEnterConfirm (deferred!) -> split.focused_pane must NOT desync to Slot1!
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        a2_inner.x + 1,
        a2_inner.y + 1
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        a2_inner.x + 1,
        a2_inner.y + 1
    )));
    assert!(app.active_thread_id() == "a1");
    assert_eq!(
        app.split.focused_pane,
        SlotId::Slot2,
        "split.focused_pane must stay on a1 when activation is deferred by profile modal"
    );
    // Cancel modal -> stays synced on a1 / Slot2
    assert!(app.handle_key_event(key(KeyCode::Esc)));
    assert_eq!(app.active_thread_id(), "a1");
    assert_eq!(app.split.focused_pane, SlotId::Slot2);

    // Keyboard directional nav into guarded a2 also defers without desyncing split.focused_pane
    assert!(!app.focus_split_slot(SlotId::Slot1));
    assert_eq!(app.active_thread_id(), "a1");
    assert_eq!(app.split.focused_pane, SlotId::Slot2);
    assert!(app.handle_key_event(key(KeyCode::Esc)));

    // Unpinning when Stage is None (pinned = [a1, a3], active_stage = None):
    let mut app2 = build_split_app();
    app2.execute_sidebar_command(":pin a1 1");
    assert_eq!(app2.split.active_stage, None);
    app2.execute_sidebar_command(":pin a3 2");
    assert_eq!(app2.split.active_stage, None);
    assert_eq!(app2.active_thread_id(), "a3");

    // Unpin focused a3 -> focus must land on remaining pinned a1, NOT orphaned EmptyStage!
    app2.execute_sidebar_command(":unpin a3");
    assert_eq!(app2.active_thread_id(), "a1");
    assert_eq!(app2.split.focused_thread_id(), Some("a1"));
    assert_ne!(app2.focused_pane(), FocusedPane::Tree);

    // Tree exit with `z` after clicking EmptyStage resyncs split.focused_pane to active_thread_id
    draw_frame_mut(&mut term, &mut app2).unwrap();
    let empty_stage_slot = app2.split.stage_slot_id();
    assert!(app2.focus_split_slot(empty_stage_slot));
    assert_eq!(app2.focused_pane(), FocusedPane::Tree);
    assert!(app2.handle_key_event(key(KeyCode::Char('z'))));
    assert!(app2.ui_prefs.sidebar_hidden);
    assert_eq!(app2.focused_pane(), FocusedPane::Composer);
    assert_eq!(
        app2.split.focused_thread_id(),
        Some(app2.active_thread_id()),
        "exiting Tree via z must align split.focused_pane with active_thread_id"
    );

    // Tree exit with Ctrl+G also resyncs cleanly
    assert!(app2.handle_key_event(ctrl('g')));
    assert_eq!(app2.focused_pane(), FocusedPane::Tree);
    assert!(app2.handle_key_event(ctrl('g')));
    assert_eq!(app2.focused_pane(), FocusedPane::Composer);
    assert_eq!(
        app2.split.focused_thread_id(),
        Some(app2.active_thread_id())
    );
}
