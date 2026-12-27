use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::ThreadKind;
use grein_tui::app::{
    palette_command_specs, resolve_composer_arg_candidates, App, AppAction, FocusedPane,
};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, HydratedTurn, PtyCell, PtyScreenSnapshot, ThreadMeta,
    TuiEngineEvent,
};
use grein_tui::keymap::KeymapPreset;
use grein_tui::runner::{
    apply_engine_event, apply_hydrated_session, draw_frame_mut, rebuild_tree_nodes,
};
use grein_tui::split::{
    SlotId, SplitDividerHit, SplitDividerKind, SplitLayout, SplitRatios,
    DEFAULT_SPLIT_RATIO_PERMILLE,
};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn alt(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::ALT)
}

fn alt_shift(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::ALT | KeyModifiers::SHIFT)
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

fn turn(id: &str, role: &str, content: &str) -> HydratedTurn {
    HydratedTurn {
        id: id.to_string(),
        role: role.to_string(),
        content: content.to_string(),
    }
}

fn build_resize_test_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "a1".to_string(),
                    title: "Agent Alpha".to_string(),
                    turns: vec![turn("t1", "assistant", "Alpha ready")],
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a2".to_string(),
                    title: "Agent Beta".to_string(),
                    turns: vec![turn("t2", "assistant", "Beta ready")],
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a3".to_string(),
                    title: "Agent Gamma".to_string(),
                    turns: vec![turn("t3", "assistant", "Gamma ready")],
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "s1".to_string(),
                    title: "Shell One".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "s2".to_string(),
                    title: "Shell Two".to_string(),
                    ..HydratedThread::default()
                },
            ],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![
                make_meta("a1", None, ThreadKind::Agent),
                make_meta("a2", None, ThreadKind::Agent),
                make_meta("a3", None, ThreadKind::Agent),
                make_meta("s1", None, ThreadKind::Terminal),
                make_meta("s2", None, ThreadKind::Terminal),
            ],
        },
    );
    app.thread_store
        .pty_screens
        .insert("s1".to_string(), make_snapshot(&["shell one"], 24, 40));
    app.thread_store
        .pty_screens
        .insert("s2".to_string(), make_snapshot(&["shell two"], 24, 40));
    rebuild_tree_nodes(&mut app);
    app
}

fn setup_mounted_four_grid(app: &mut App) {
    app.execute_sidebar_command(":pin a2 1");
    app.execute_sidebar_command(":pin a3 1");
    app.execute_sidebar_command(":pin s1 3");
    assert_eq!(app.split.layout, SplitLayout::FourGrid);
    assert!(app.request_activate_thread("a1", true));
    assert_eq!(app.split.focused_pane, app.split.stage_slot_id());
}

fn find_divider(app: &App, kind: SplitDividerKind) -> SplitDividerHit {
    app.split
        .dividers
        .iter()
        .find(|d| d.kind == kind)
        .cloned()
        .unwrap_or_else(|| panic!("expected divider {kind:?}, got {:?}", app.split.dividers))
}

fn click_once(app: &mut App, x: u16, y: u16) {
    assert!(app.handle_mouse_event(mouse(MouseEventKind::Down(MouseButton::Left), x, y)));
    let _ = app.handle_mouse_event(mouse(MouseEventKind::Up(MouseButton::Left), x, y));
}

fn double_click(app: &mut App, x: u16, y: u16) {
    click_once(app, x, y);
    click_once(app, x, y);
}

#[test]
fn vertical_divider_mouse_drag_updates_two_equal_and_four_grid_and_defers_pty_resize() {
    // 1. TwoEqual with two Shells: PtyResize is deferred during Drag until Up(Left)
    let mut app = build_resize_test_app();
    app.execute_sidebar_command(":pin s1 1");
    assert!(app.request_activate_thread("s2", true));
    let mut term = Terminal::new(TestBackend::new(140, 34)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();

    let vdiv = find_divider(&app, SplitDividerKind::Vertical);
    let start_x = vdiv.rect.x;
    let start_y = vdiv.rect.y + vdiv.rect.height / 2;
    let target_x = start_x + 16;

    app.pending_actions.clear();
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        start_x,
        start_y
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        target_x,
        start_y
    )));
    assert!(
        app.split.ratios.col_x > DEFAULT_SPLIT_RATIO_PERMILLE,
        "expected col_x > 500 during drag, got {:?}",
        app.split.ratios
    );
    assert!(
        !app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::PtyResize { .. })),
        "PtyResize must be deferred during divider drag: {:?}",
        app.pending_actions
    );

    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        target_x,
        start_y
    )));
    assert!(
        app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::PtyResize { thread_id, .. } if thread_id == "s1")),
        "expected PtyResize for s1 on Up(Left): {:?}",
        app.pending_actions
    );
    assert!(
        app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::PtyResize { thread_id, .. } if thread_id == "s2")),
        "expected PtyResize for s2 on Up(Left): {:?}",
        app.pending_actions
    );

    draw_frame_mut(&mut term, &mut app).unwrap();
    let left_rect = app.split.hit_for_slot(SlotId::Slot1).unwrap().outer_rect;
    let right_rect = app.split.hit_for_slot(SlotId::Slot2).unwrap().outer_rect;
    assert!(
        left_rect.width > right_rect.width,
        "expected widened left pane ({left_rect:?}) > right pane ({right_rect:?})"
    );

    // 2. Mounted FourGrid: Vertical drag away from CrossSection changes col_x only
    let mut grid_app = build_resize_test_app();
    setup_mounted_four_grid(&mut grid_app);
    draw_frame_mut(&mut term, &mut grid_app).unwrap();
    let g_vdiv = find_divider(&grid_app, SplitDividerKind::Vertical);
    let g_x = g_vdiv.rect.x;
    let g_y = g_vdiv.rect.y + 1;
    let g_target_x = g_x.saturating_sub(14);

    grid_app.pending_actions.clear();
    assert!(grid_app.handle_mouse_event(mouse(MouseEventKind::Down(MouseButton::Left), g_x, g_y)));
    assert!(grid_app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        g_target_x,
        g_y
    )));
    assert!(grid_app.split.ratios.col_x < DEFAULT_SPLIT_RATIO_PERMILLE);
    assert_eq!(grid_app.split.ratios.left_y, DEFAULT_SPLIT_RATIO_PERMILLE);
    assert_eq!(grid_app.split.ratios.right_y, DEFAULT_SPLIT_RATIO_PERMILLE);
    assert!(!grid_app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::PtyResize { .. })));
    assert!(grid_app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        g_target_x,
        g_y
    )));
    assert!(grid_app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::PtyResize { thread_id, .. } if thread_id == "s1")));
}

#[test]
fn four_grid_independent_row_dividers_magnetic_snap_breakout_and_cross_section_drag() {
    let mut app = build_resize_test_app();
    setup_mounted_four_grid(&mut app);
    let mut term = Terminal::new(TestBackend::new(140, 36)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();

    // Drag HorizontalLeft up by 6 rows -> independent left_y != right_y, no CrossSection
    let h_left = find_divider(&app, SplitDividerKind::HorizontalLeft);
    let hl_x = h_left.rect.x + 2;
    let hl_y = h_left.rect.y;
    let hl_target_y = hl_y.saturating_sub(6);

    assert!(app.handle_mouse_event(mouse(MouseEventKind::Down(MouseButton::Left), hl_x, hl_y)));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        hl_x,
        hl_target_y
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        hl_x,
        hl_target_y
    )));

    assert!(app.split.ratios.left_y < DEFAULT_SPLIT_RATIO_PERMILLE);
    assert_eq!(app.split.ratios.right_y, DEFAULT_SPLIT_RATIO_PERMILLE);
    assert!(!app.split.ratios.is_rows_aligned());

    draw_frame_mut(&mut term, &mut app).unwrap();
    assert!(!app
        .split
        .dividers
        .iter()
        .any(|d| d.kind == SplitDividerKind::CrossSection));

    // Drag HorizontalRight down by 6 rows -> independent opposite tilt
    let h_right = find_divider(&app, SplitDividerKind::HorizontalRight);
    let hr_x = h_right.rect.x + h_right.rect.width.saturating_sub(3);
    let hr_y = h_right.rect.y;
    let hr_down_y = hr_y + 6;

    assert!(app.handle_mouse_event(mouse(MouseEventKind::Down(MouseButton::Left), hr_x, hr_y)));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        hr_x,
        hr_down_y
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        hr_x,
        hr_down_y
    )));
    assert!(app.split.ratios.right_y > DEFAULT_SPLIT_RATIO_PERMILLE);
    assert_ne!(app.split.ratios.left_y, app.split.ratios.right_y);

    // Drag HorizontalRight within +/-2 rows of HorizontalLeft -> magnetic snap aligns & spawns CrossSection
    draw_frame_mut(&mut term, &mut app).unwrap();
    let h_left_cur = find_divider(&app, SplitDividerKind::HorizontalLeft);
    let h_right_cur = find_divider(&app, SplitDividerKind::HorizontalRight);
    let snap_target_y = h_left_cur.rect.y + 1;
    let hr2_x = h_right_cur.rect.x + h_right_cur.rect.width.saturating_sub(3);

    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        hr2_x,
        h_right_cur.rect.y
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        hr2_x,
        snap_target_y
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        hr2_x,
        snap_target_y
    )));
    assert_eq!(app.split.ratios.right_y, app.split.ratios.left_y);
    assert!(app.split.ratios.is_rows_aligned());

    draw_frame_mut(&mut term, &mut app).unwrap();
    assert!(app
        .split
        .dividers
        .iter()
        .any(|d| d.kind == SplitDividerKind::CrossSection));

    // Break out beyond +/-2 rows -> unaligns and removes CrossSection
    let h_right_aligned = find_divider(&app, SplitDividerKind::HorizontalRight);
    let break_x = h_right_aligned.rect.x + h_right_aligned.rect.width.saturating_sub(3);
    let break_y = h_right_aligned.rect.y + 6;
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        break_x,
        h_right_aligned.rect.y
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        break_x,
        break_y
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        break_x,
        break_y
    )));
    assert!(!app.split.ratios.is_rows_aligned());
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert!(!app
        .split
        .dividers
        .iter()
        .any(|d| d.kind == SplitDividerKind::CrossSection));

    // Re-align via /:resize align, then drag CrossSection diagonally to resize col_x and both y simultaneously
    app.execute_sidebar_command(":resize align");
    draw_frame_mut(&mut term, &mut app).unwrap();
    let cross = find_divider(&app, SplitDividerKind::CrossSection);
    let prev_col = app.split.ratios.col_x;
    let prev_y = app.split.ratios.left_y;
    let dest_x = cross.rect.x + 12;
    let dest_y = cross.rect.y + 4;

    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        cross.rect.x,
        cross.rect.y
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        dest_x,
        dest_y
    )));
    assert!(app.handle_mouse_event(mouse(MouseEventKind::Up(MouseButton::Left), dest_x, dest_y)));
    assert!(app.split.ratios.col_x > prev_col);
    assert!(app.split.ratios.left_y > prev_y);
    assert_eq!(app.split.ratios.left_y, app.split.ratios.right_y);
}

#[test]
fn double_click_on_divider_resets_single_seam_or_all_on_cross_section() {
    let mut app = build_resize_test_app();
    setup_mounted_four_grid(&mut app);
    app.split.ratios = SplitRatios {
        col_x: 650,
        left_y: 350,
        right_y: 700,
    };
    let mut term = Terminal::new(TestBackend::new(140, 36)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();

    // Double-click HorizontalLeft -> resets only left_y
    let h_left = find_divider(&app, SplitDividerKind::HorizontalLeft);
    double_click(&mut app, h_left.rect.x + 2, h_left.rect.y);
    assert_eq!(app.split.ratios.left_y, DEFAULT_SPLIT_RATIO_PERMILLE);
    assert_eq!(app.split.ratios.col_x, 650);
    assert_eq!(app.split.ratios.right_y, 700);

    // Double-click Vertical (away from aligned center) -> resets only col_x
    draw_frame_mut(&mut term, &mut app).unwrap();
    let v_div = find_divider(&app, SplitDividerKind::Vertical);
    double_click(&mut app, v_div.rect.x, v_div.rect.y + 1);
    assert_eq!(app.split.ratios.col_x, DEFAULT_SPLIT_RATIO_PERMILLE);
    assert_eq!(app.split.ratios.left_y, DEFAULT_SPLIT_RATIO_PERMILLE);
    assert_eq!(app.split.ratios.right_y, 700);

    // Double-click CrossSection -> resets all three ratios to 500/500/500
    app.split.ratios = SplitRatios {
        col_x: 650,
        left_y: 350,
        right_y: 350,
    };
    draw_frame_mut(&mut term, &mut app).unwrap();
    let cross = find_divider(&app, SplitDividerKind::CrossSection);
    // Modified Shift+Click on divider does not trigger double-click reset
    let shift_down = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: cross.rect.x,
        row: cross.rect.y,
        modifiers: KeyModifiers::SHIFT,
    };
    let shift_up = MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        ..shift_down
    };
    app.handle_mouse_event(shift_down);
    app.handle_mouse_event(shift_up);
    app.handle_mouse_event(shift_down);
    app.handle_mouse_event(shift_up);
    assert_eq!(app.split.ratios.col_x, 650);

    // Opening Help modal mid-drag clears active_divider_drag cleanly
    app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        cross.rect.x,
        cross.rect.y,
    ));
    assert!(app.split.active_divider_drag.is_some());
    app.handle_key_event(alt(KeyCode::Char('p')));
    assert!(app.split.active_divider_drag.is_none());
    app.handle_key_event(key(KeyCode::Esc));

    assert!(app.request_activate_thread("a1", true));
    draw_frame_mut(&mut term, &mut app).unwrap();
    let cross = find_divider(&app, SplitDividerKind::CrossSection);
    double_click(&mut app, cross.rect.x, cross.rect.y);
    assert_eq!(app.split.ratios, SplitRatios::default());

    // Tall-terminal keyboard crossing snaps cleanly across neighbor rather than jumping past
    let mut tall_term = Terminal::new(TestBackend::new(140, 120)).unwrap();
    app.split.ratios = SplitRatios {
        col_x: 500,
        left_y: 510,
        right_y: 500,
    };
    assert!(app.request_activate_thread("a1", true));
    draw_frame_mut(&mut tall_term, &mut app).unwrap();
    let stage_left = matches!(app.split.stage_slot_id(), SlotId::Slot1 | SlotId::Slot3);
    if !stage_left {
        app.split.ratios = SplitRatios {
            col_x: 500,
            left_y: 500,
            right_y: 510,
        };
    }
    assert!(app.handle_key_event(alt_shift(KeyCode::Up)));
    assert_eq!(app.split.ratios.left_y, 500);
    assert_eq!(app.split.ratios.right_y, 500);
}

#[test]
fn keyboard_alt_shift_arrows_and_alt_zero_resize_snap_breakout_reset_and_pty_passthrough() {
    // 1. Single-pane live Terminal forwards Alt+Shift+Arrows and Alt+0 to PtyWrite
    let mut single_app = build_resize_test_app();
    assert!(single_app.request_activate_thread("s1", true));
    assert_eq!(single_app.focused_pane(), FocusedPane::Terminal);
    single_app.pending_actions.clear();

    assert!(single_app.handle_key_event(alt_shift(KeyCode::Left)));
    assert!(single_app.handle_key_event(alt(KeyCode::Char('0'))));
    assert_eq!(single_app.split.ratios, SplitRatios::default());
    let writes: Vec<Vec<u8>> = single_app
        .pending_actions
        .drain(..)
        .filter_map(|a| match a {
            AppAction::PtyWrite { bytes, .. } => Some(bytes),
            _ => None,
        })
        .collect();
    assert_eq!(
        writes.len(),
        2,
        "expected PTY passthrough bytes: {writes:?}"
    );

    // 2. TwoEqual: Left/Right adjust col_x; Up/Down is a no-op
    let mut two_app = build_resize_test_app();
    two_app.execute_sidebar_command(":pin s1 1");
    assert!(two_app.request_activate_thread("s2", true));
    let mut term = Terminal::new(TestBackend::new(140, 36)).unwrap();
    draw_frame_mut(&mut term, &mut two_app).unwrap();

    two_app.pending_actions.clear();
    assert!(two_app.handle_key_event(alt_shift(KeyCode::Right)));
    assert_eq!(two_app.split.ratios.col_x, 550);
    assert!(two_app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::PtyResize { thread_id, .. } if thread_id == "s1")));
    assert!(two_app.handle_key_event(alt_shift(KeyCode::Up)));
    assert_eq!(
        two_app.split.ratios,
        SplitRatios {
            col_x: 550,
            left_y: 500,
            right_y: 500
        }
    );
    assert!(two_app.handle_key_event(alt_shift(KeyCode::Left)));
    assert_eq!(two_app.split.ratios.col_x, 500);

    // 3. ThreeLeftOneRightTwo: Up/Down ignored in full-height left col, adjusts right_y in right col
    let mut three_app = build_resize_test_app();
    three_app.execute_sidebar_command(":pin a2 1"); // Left=a2, Right=a1
    three_app.execute_sidebar_command(":pin a3 1"); // Left=a2, TR=a3, BR=a1
    draw_frame_mut(&mut term, &mut three_app).unwrap();
    assert!(three_app.focus_split_slot(SlotId::Slot1));
    assert!(three_app.handle_key_event(alt_shift(KeyCode::Down)));
    assert_eq!(three_app.split.ratios.left_y, 500);
    assert_eq!(three_app.split.ratios.right_y, 500);
    assert!(three_app.focus_split_slot(SlotId::Slot2));
    assert!(three_app.handle_key_event(alt_shift(KeyCode::Down)));
    assert_eq!(three_app.split.ratios.right_y, 550);
    assert_eq!(three_app.split.ratios.left_y, 500);

    // 4. Mounted FourGrid: smooth break-out from aligned +, moving away, magnetic snap, Alt+0 reset
    let mut grid_app = build_resize_test_app();
    setup_mounted_four_grid(&mut grid_app);
    draw_frame_mut(&mut term, &mut grid_app).unwrap();
    assert_eq!(
        grid_app.split.effective_layout(false),
        SplitLayout::FourGrid
    );

    let stage_slot = grid_app.split.stage_slot_id();
    assert_eq!(grid_app.split.focused_pane, stage_slot);
    let stage_in_left = matches!(stage_slot, SlotId::Slot1 | SlotId::Slot3);
    let stage_y = |app: &App| {
        if stage_in_left {
            app.split.ratios.left_y
        } else {
            app.split.ratios.right_y
        }
    };
    let other_y = |app: &App| {
        if stage_in_left {
            app.split.ratios.right_y
        } else {
            app.split.ratios.left_y
        }
    };

    // Break out from aligned 500/500 without getting trapped
    assert!(grid_app.handle_key_event(alt_shift(KeyCode::Down)));
    assert_eq!(stage_y(&grid_app), 550);
    assert_eq!(other_y(&grid_app), 500);

    // Move away (Down) without snapping back
    assert!(grid_app.handle_key_event(alt_shift(KeyCode::Down)));
    assert_eq!(stage_y(&grid_app), 600);

    // Approach neighbor (Up): 600 -> 550 -> within +/-2 rows of 500 on 35-row pane -> snaps to 500
    assert!(grid_app.handle_key_event(alt_shift(KeyCode::Up)));
    assert_eq!(stage_y(&grid_app), 500);

    // Snap when crossing neighbor
    if stage_in_left {
        grid_app.split.ratios.left_y = 480;
    } else {
        grid_app.split.ratios.right_y = 480;
    }
    assert!(grid_app.handle_key_event(alt_shift(KeyCode::Down)));
    assert_eq!(stage_y(&grid_app), 500);

    // Alt+0 resets all ratios and queues PtyResize + status notice
    assert!(grid_app.handle_key_event(alt_shift(KeyCode::Right)));
    assert!(grid_app.handle_key_event(alt_shift(KeyCode::Up)));
    assert_ne!(grid_app.split.ratios, SplitRatios::default());
    grid_app.pending_actions.clear();
    assert!(grid_app.handle_key_event(alt(KeyCode::Char('0'))));
    assert_eq!(grid_app.split.ratios, SplitRatios::default());
    assert_eq!(
        grid_app.interaction.status_notice.as_deref(),
        Some("Reset split pane sizes to 50/50")
    );
    assert!(grid_app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::PtyResize { thread_id, .. } if thread_id == "s1")));
}

#[test]
fn resize_slash_commands_autocomplete_palette_and_help_modal_fit_110x30() {
    let mut app = build_resize_test_app();
    setup_mounted_four_grid(&mut app);
    let mut term = Terminal::new(TestBackend::new(140, 36)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();

    // Status display with no args
    app.submit_composer_prompt("/:resize");
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Split ratios: col 50%, left 50%, right 50%")
    );

    // Numeric percentage sets col_x (including '%' suffix and resizesplit alias)
    app.submit_composer_prompt("/:resize 65%");
    assert_eq!(app.split.ratios.col_x, 650);
    app.submit_composer_prompt("/:resizesplit 45");
    assert_eq!(app.split.ratios.col_x, 450);

    // Axis subcommands
    app.submit_composer_prompt("/:resize left 70");
    assert_eq!(app.split.ratios.left_y, 700);
    app.submit_composer_prompt("/:resize right 35");
    assert_eq!(app.split.ratios.right_y, 350);
    app.submit_composer_prompt("/:resize col 40");
    assert_eq!(app.split.ratios.col_x, 400);

    // Align matches focused column (Slot4 is right col -> aligns left to right 350)
    assert!(app.focus_split_slot(SlotId::Slot4));
    app.submit_composer_prompt("/:resize align");
    assert_eq!(app.split.ratios.left_y, 350);
    assert_eq!(app.split.ratios.right_y, 350);

    // Align from left col syncs right to left
    assert!(app.focus_split_slot(SlotId::Slot1));
    app.submit_composer_prompt("/:resize left 65");
    app.submit_composer_prompt("/:resize align");
    assert_eq!(app.split.ratios.left_y, 650);
    assert_eq!(app.split.ratios.right_y, 650);

    // Reset restores 500/500/500
    app.submit_composer_prompt("/:resize reset");
    assert_eq!(app.split.ratios, SplitRatios::default());
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Reset split pane sizes to 50/50")
    );

    // Clamping respects MIN_SPLIT_PANE_WIDTH on narrow width
    app.submit_composer_prompt("/:resize 10");
    assert!(app.split.ratios.col_x > 100);

    // Invalid inputs set clear usage notice without mutating ratios
    let before = app.split.ratios;
    for bad in [
        "/:resize bogus",
        "/:resize 5",
        "/:resize 95",
        "/:resize left",
        "/:resize top 50",
    ] {
        app.submit_composer_prompt(bad);
        let notice = app.interaction.status_notice.as_deref().unwrap_or("");
        assert!(notice.starts_with("Usage: /:resize"), "for {bad}: {notice}");
        assert_eq!(app.split.ratios, before);
    }

    // Registry, composer autocomplete, and palette parity
    let specs = palette_command_specs();
    assert!(specs.iter().any(|(name, _)| *name == "resize"));
    assert!(specs.iter().any(|(name, _)| *name == "resizesplit"));

    let first_cands = resolve_composer_arg_candidates(&app, "/:resize ");
    for expected in ["reset", "align", "col", "left", "right", "50", "65"] {
        assert!(
            first_cands.iter().any(|c| c == expected),
            "missing {expected} in {first_cands:?}"
        );
    }
    let second_cands = resolve_composer_arg_candidates(&app, "/:resize left ");
    for expected in ["30", "35", "50", "65", "70"] {
        assert!(
            second_cands.iter().any(|c| c == expected),
            "missing {expected} in {second_cands:?}"
        );
    }

    app.set_focus(FocusedPane::Composer);
    for ch in "/:resize r".chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }
    let comp_matches: Vec<String> = app
        .composer
        .composer_completion
        .as_ref()
        .map(|c| c.matches.iter().map(|m| m.full_text.clone()).collect())
        .unwrap_or_default();
    assert!(
        comp_matches.iter().any(|m| m == "reset"),
        "{comp_matches:?}"
    );

    app.open_command_palette("resize ");
    let (_, _, _, pal_cands) = app
        .palette_arg_candidates()
        .expect("palette arg candidates");
    assert!(pal_cands.iter().any(|c| c == "align"), "{pal_cands:?}");
    app.handle_key_event(key(KeyCode::Esc));

    // Help modal documents resize shortcuts & /:resize and fits 110x30 without scroll in both keymaps
    for preset in [KeymapPreset::Standard, KeymapPreset::MacOs] {
        let mut help_app = App::new();
        help_app.ui_prefs.keymap.preset = preset;
        help_app.modals.active = Some(grein_tui::app::OverlayModal::Help(Default::default()));
        let mut help_term = Terminal::new(TestBackend::new(110, 30)).unwrap();
        draw_frame_mut(&mut help_term, &mut help_app).unwrap();
        assert_eq!(
            help_app.modals.help().map_or(0, |h| h.max_scroll),
            0,
            "help modal must fit 110x30 without scroll for {preset:?}"
        );
        let buf = help_term.backend().buffer();
        let mut screen = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                screen.push_str(buf[(x, y)].symbol());
            }
            screen.push('\n');
        }
        assert!(screen.contains("/:resize"), "{screen}");
        match preset {
            KeymapPreset::Standard => {
                assert!(screen.contains("Alt+Shift+Arrows, Alt+0"), "{screen}");
            }
            KeymapPreset::MacOs => {
                assert!(screen.contains("Opt+Shift+Arrows, Opt+0"), "{screen}");
            }
        }
    }
}
