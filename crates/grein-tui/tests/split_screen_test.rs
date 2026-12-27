use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use grein_core::ThreadKind;
use grein_tui::app::{ActiveModal, App, AppAction, FocusedPane};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, HydratedTurn, PtyCell, PtyScreenSnapshot, ThreadMeta,
    TuiEngineEvent, TuiEnginePort,
};
use grein_tui::runner::{
    apply_engine_event, apply_hydrated_session, draw_frame_mut, handle_event, rebuild_tree_nodes,
    run_with_engine_events,
};
use grein_tui::split::{SlotId, SplitLayout, SplitPaneKind, MAX_PINNED_PANES};
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;
use tokio::sync::mpsc;
use tokio::time::timeout;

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

fn render_full(terminal: &Terminal<TestBackend>) -> String {
    render_rect(terminal, terminal.backend().buffer().area)
}

fn turn(id: &str, role: &str, content: &str) -> HydratedTurn {
    HydratedTurn {
        id: id.to_string(),
        role: role.to_string(),
        content: content.to_string(),
    }
}

fn build_multi_pane_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "g1".to_string(),
                    title: "Workspace Group".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a1".to_string(),
                    title: "Agent Alpha".to_string(),
                    turns: vec![
                        turn("t1", "user", "Inspect alpha"),
                        turn("t2", "assistant", "Alpha response ready"),
                    ],
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a2".to_string(),
                    title: "Agent Beta".to_string(),
                    turns: vec![
                        turn("t3", "user", "Inspect beta"),
                        turn(
                            "t4",
                            "assistant",
                            "Beta_token_word line one\nSecond beta line",
                        ),
                    ],
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a3".to_string(),
                    title: "Agent Gamma".to_string(),
                    turns: vec![turn("t5", "assistant", "Gamma response ready")],
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a4".to_string(),
                    title: "Agent Delta".to_string(),
                    turns: vec![turn("t6", "assistant", "Delta response ready")],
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
                make_meta("g1", None, ThreadKind::Group),
                make_meta("a1", Some("g1"), ThreadKind::Agent),
                make_meta("a2", Some("g1"), ThreadKind::Agent),
                make_meta("a3", None, ThreadKind::Agent),
                make_meta("a4", None, ThreadKind::Agent),
                make_meta("s1", Some("g1"), ThreadKind::Terminal),
                make_meta("s2", None, ThreadKind::Terminal),
            ],
        },
    );
    rebuild_tree_nodes(&mut app);
    app
}

fn select_thread_in_tree(app: &mut App, thread_id: &str) {
    let idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, grein_tui::ui::tree::TreeNode::Thread(t) if t.id == thread_id))
        .expect("thread present in tree");
    app.thread_store.tree.select_index(idx);
}

#[test]
fn pin_modal_overlay_renders_ascii_diagrams_pins_layouts_collapses_and_enforces_guards() {
    let mut app = build_multi_pane_app();
    let mut term = Terminal::new(TestBackend::new(120, 34)).unwrap();
    app.set_focus(FocusedPane::Tree);

    // Group pin guard renders notice and never opens modal
    select_thread_in_tree(&mut app, "g1");
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert!(app.pin_slot_picker().is_none());
    draw_frame_mut(&mut term, &mut app).unwrap();
    let screen = render_full(&term);
    assert!(screen.contains("Cannot pin group folders"), "{screen}");

    // Open PinSlotPickerModal for a2 -> verify ASCII diagrams and hints render
    select_thread_in_tree(&mut app, "a2");
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert_eq!(app.top_modal(), Some(ActiveModal::PinSlotPicker));
    draw_frame_mut(&mut term, &mut app).unwrap();
    let modal_screen = render_full(&term);
    assert!(modal_screen.contains("Pin Pane Layout"), "{modal_screen}");
    assert!(modal_screen.contains("Agent Beta"), "{modal_screen}");
    assert!(modal_screen.contains("NEW"), "{modal_screen}");
    assert!(modal_screen.contains("STG"), "{modal_screen}");
    assert!(modal_screen.contains("┌──────┬──────┐"), "{modal_screen}");
    assert!(modal_screen.contains("Enter Pin"), "{modal_screen}");

    // Pin 1st pane (2 equal: Left Pin | Right Stage)
    assert!(app.handle_key_event(key(KeyCode::Char('1'))));
    assert_eq!(app.split.layout, SplitLayout::TwoEqual);
    assert_eq!(app.split.pane_count(), 2);

    // Open 1+2 / 2+1 modal for a3 -> verify 4 ASCII diagrams render -> pick 1+2 Top-Right ('1')
    select_thread_in_tree(&mut app, "a3");
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    draw_frame_mut(&mut term, &mut app).unwrap();
    let modal_3 = render_full(&term);
    assert!(modal_3.contains("1+2"), "{modal_3}");
    assert!(modal_3.contains("2+1"), "{modal_3}");
    assert!(modal_3.contains("1-4"), "{modal_3}");
    assert!(app.handle_key_event(key(KeyCode::Char('1'))));
    assert_eq!(app.split.layout, SplitLayout::ThreeLeftOneRightTwo);
    assert_eq!(app.split.pane_count(), 3);

    // Pin 3rd pane s1 -> 2x2 modal -> Enter pins into 2x2
    select_thread_in_tree(&mut app, "s1");
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    draw_frame_mut(&mut term, &mut app).unwrap();
    let modal_4 = render_full(&term);
    assert!(modal_4.contains("2×2"), "{modal_4}");
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(app.split.layout, SplitLayout::FourGrid);
    assert_eq!(app.split.pinned.len(), MAX_PINNED_PANES);

    // 4th pin guard -> toast/notice rendered, never panics
    select_thread_in_tree(&mut app, "a4");
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert!(app.pin_slot_picker().is_none());
    draw_frame_mut(&mut term, &mut app).unwrap();
    let guard_screen = render_full(&term);
    assert!(
        guard_screen.contains("Cannot pin more than 3 panes"),
        "{guard_screen}"
    );

    // Collapse 4 -> 3 -> 2 -> 1 by pressing 'p' on pinned threads
    select_thread_in_tree(&mut app, "s1");
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert_eq!(app.split.pane_count(), 3);
    select_thread_in_tree(&mut app, "a3");
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert_eq!(app.split.pane_count(), 2);
    assert_eq!(app.split.layout, SplitLayout::TwoEqual);
    select_thread_in_tree(&mut app, "a2");
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert_eq!(app.split.pane_count(), 1);
    assert_eq!(app.split.layout, SplitLayout::Single);
    assert!(!app.split.is_split());
}

#[test]
fn focused_only_composer_pin_badges_in_headers_and_sidebar_and_focus_switching() {
    let mut app = build_multi_pane_app();
    // Fill a2 with enough lines to verify unfocused pinned Agent uses full pane height
    let mut long_beta = String::new();
    for i in 0..30 {
        long_beta.push_str(&format!("Beta line {i:02}\n"));
    }
    app.thread_store
        .thread_transcripts
        .insert("a2".to_string(), long_beta);
    app.thread_store.thread_blocks.remove("a2");
    app.thread_store.thread_blocks_synced_md.remove("a2");
    app.transcript_viewport_mut("a2").scroll_to_top();

    app.execute_sidebar_command(":pin a2 1");
    app.request_activate_thread("a1", true);

    let mut term = Terminal::new(TestBackend::new(120, 28)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();

    assert_eq!(app.split.rendered_panes.len(), 2);
    let left_hit = app.split.hit_for_slot(SlotId::Slot1).unwrap().clone();
    let right_hit = app.split.hit_for_slot(SlotId::Slot2).unwrap().clone();
    assert!(left_hit.is_pinned);
    assert!(!left_hit.is_focused);
    assert!(left_hit.composer_inner.is_none());
    assert!(!right_hit.is_pinned);
    assert!(right_hit.is_focused);
    assert!(right_hit.composer_inner.is_some());

    // Border highlight matches theme.border_focused ONLY on focused pane
    let focused_border_fg = app.ui_prefs.theme_palette.border_focused;
    let unfocused_border_fg = app.ui_prefs.theme_palette.border_unfocused;
    let buf = term.backend().buffer();
    assert_eq!(
        buf[(left_hit.outer_rect.x, left_hit.outer_rect.y)].fg,
        unfocused_border_fg
    );
    assert_eq!(
        buf[(right_hit.outer_rect.x, right_hit.outer_rect.y)].fg,
        focused_border_fg
    );

    // Pinned pane header contains 📌 AND sidebar row contains 📌
    let left_header = render_rect(
        &term,
        Rect::new(
            left_hit.outer_rect.x,
            left_hit.outer_rect.y,
            left_hit.outer_rect.width,
            1,
        ),
    );
    assert!(left_header.contains("📌"), "{left_header}");
    let sidebar_text = render_rect(&term, Rect::new(0, 0, left_hit.outer_rect.x, 27));
    assert!(sidebar_text.contains("📌"), "{sidebar_text}");

    // Left (unfocused pinned) pane omits Composer `ᛇ` and fills full inner height with transcript
    let left_text = render_rect(&term, left_hit.outer_rect);
    let right_text = render_rect(&term, right_hit.outer_rect);
    assert!(
        !left_text.contains("ᛇ "),
        "unfocused pinned pane must omit Composer:\n{left_text}"
    );
    assert!(
        left_text.contains("Beta line 24"),
        "expected full-height transcript in unfocused pinned pane:\n{left_text}"
    );
    assert!(
        right_text.contains("ᛇ "),
        "focused pane must show Composer:\n{right_text}"
    );

    // Switch focus via Ctrl+G then w -> pinned a2 becomes focused and renders Composer `ᛇ`
    assert!(app.handle_key_event(ctrl('g')));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    assert!(app.handle_key_event(key(KeyCode::Char('w'))));
    assert_eq!(app.active_thread_id(), "a2");
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    draw_frame_mut(&mut term, &mut app).unwrap();
    let left_hit_after = app.split.hit_for_slot(SlotId::Slot1).unwrap().clone();
    let right_hit_after = app.split.hit_for_slot(SlotId::Slot2).unwrap().clone();
    assert!(left_hit_after.is_focused);
    assert!(left_hit_after.composer_inner.is_some());
    assert!(!right_hit_after.is_focused);
    assert!(right_hit_after.composer_inner.is_none());

    let left_after_text = render_rect(&term, left_hit_after.outer_rect);
    let right_after_text = render_rect(&term, right_hit_after.outer_rect);
    assert!(left_after_text.contains("ᛇ "), "{left_after_text}");
    assert!(!right_after_text.contains("ᛇ "), "{right_after_text}");
}

#[test]
fn empty_stage_hint_and_anti_duplication_when_selecting_pinned_in_sidebar() {
    let mut app = build_multi_pane_app();
    // Pin a1 itself (active thread) -> active_stage becomes None!
    app.execute_sidebar_command(":pin a1 1");
    assert_eq!(app.split.active_stage, None);

    let mut term = Terminal::new(TestBackend::new(120, 28)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    let stage_hit = app.split.hit_for_slot(SlotId::Slot2).unwrap().clone();
    assert_eq!(stage_hit.kind, SplitPaneKind::EmptyStage);
    let stage_inner = stage_hit.content_inner.unwrap();
    let stage_text = render_rect(&term, stage_inner);
    let stage_norm = stage_text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        stage_norm.contains("Select an unpinned agent or shell in ᛇ Grein for the Active Stage"),
        "{stage_text}"
    );

    // Selecting Group in MANAGE · GREIN keeps empty-stage hint cleanly
    app.set_focus(FocusedPane::Tree);
    select_thread_in_tree(&mut app, "g1");
    draw_frame_mut(&mut term, &mut app).unwrap();
    let stage_text_group = render_rect(&term, stage_inner);
    let stage_group_norm = stage_text_group
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        stage_group_norm
            .contains("Select an unpinned agent or shell in ᛇ Grein for the Active Stage"),
        "{stage_text_group}"
    );

    // Now place a3 on Active Stage, then select pinned a1 in sidebar -> never duplicates a1 into Stage!
    app.request_activate_thread("a3", true);
    assert_eq!(app.split.active_stage.as_deref(), Some("a3"));
    app.set_focus(FocusedPane::Tree);
    select_thread_in_tree(&mut app, "a1");
    draw_frame_mut(&mut term, &mut app).unwrap();
    let stage_after_hover = render_rect(&term, stage_hit.outer_rect);
    assert!(
        stage_after_hover.contains("Gamma response ready"),
        "{stage_after_hover}"
    );
    assert!(
        !stage_after_hover.contains("Alpha response ready"),
        "{stage_after_hover}"
    );

    // Pressing Enter on pinned a1 focuses pinned Slot1 without replacing Active Stage a3
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
    assert_eq!(app.split.active_stage.as_deref(), Some("a3"));
    assert_eq!(app.active_thread_id(), "a1");
}

#[test]
fn per_pane_mouse_click_focus_wheel_scroll_drag_double_and_triple_click_selection() {
    let mut app = build_multi_pane_app();
    // Seed a2 with long scrollable content containing distinct words & lines
    let mut beta_md = String::from("# User: header\n\n## Assistant\n");
    for i in 0..40 {
        beta_md.push_str(&format!("line_{i:02} alpha_word_{i:02} tail\n"));
    }
    app.thread_store
        .thread_transcripts
        .insert("a2".to_string(), beta_md);
    app.thread_store.thread_blocks.remove("a2");
    app.thread_store.thread_blocks_synced_md.remove("a2");
    app.transcript_viewport_mut("a2").scroll_to_top();

    // Pin a2 to Right (slot 1), s1 to Bottom-Left? Let's do 2x2 or 1+2:
    // Pin a2 to slot 1 (Right in 2-equal), then pin s1 to Bottom-Right in 1+2?
    // Actually: pin s1 to slot 0 (Left), then pin a2 to slot 2 (Bottom-Right in 1+2), leaving a1 at slot 1 (Top-Right)!
    app.execute_sidebar_command(":pin s1 1");
    app.execute_sidebar_command(":pin a2 2");
    app.request_activate_thread("a1", true);
    app.thread_store
        .pty_screens
        .insert("s1".to_string(), make_snapshot(&["shell_ready"], 24, 40));

    let mut term = Terminal::new(TestBackend::new(120, 32)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();

    let s1_hit = app.split.hit_for_slot(SlotId::Slot1).unwrap().clone(); // Left pinned Shell
    let a1_hit = app.split.hit_for_slot(SlotId::Slot2).unwrap().clone(); // Top-Right Stage Agent (focused)
    let a2_hit = app.split.hit_for_slot(SlotId::Slot3).unwrap().clone(); // Bottom-Right pinned Agent (unfocused)
    assert_eq!(s1_hit.thread_id.as_deref(), Some("s1"));
    assert_eq!(a1_hit.thread_id.as_deref(), Some("a1"));
    assert_eq!(a2_hit.thread_id.as_deref(), Some("a2"));

    // 1. Mouse wheel over unfocused pinned Shell s1 queues PtyScroll for s1 without changing focus
    app.pending_actions.clear();
    let s1_inner = s1_hit.content_inner.unwrap();
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::ScrollUp,
        s1_inner.x + 1,
        s1_inner.y + 1
    )));
    assert_eq!(app.active_thread_id(), "a1");
    assert_eq!(app.split.focused_pane, SlotId::Slot2);
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::PtyScroll { thread_id, delta: 3 } if thread_id == "s1"
    )));
    app.pending_actions.clear();

    // 2. Mouse wheel over unfocused pinned Agent a2 scrolls a2's viewport without changing focus
    let a2_inner = a2_hit.content_inner.unwrap();
    let initial_a2_scroll = app.transcript_viewport("a2").scroll_offset();
    assert!(
        initial_a2_scroll > 3,
        "expected scrollable a2 viewport, got {initial_a2_scroll}"
    );
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::ScrollUp,
        a2_inner.x + 2,
        a2_inner.y + 2
    )));
    assert_eq!(
        app.transcript_viewport("a2").scroll_offset(),
        initial_a2_scroll - 3
    );
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::ScrollDown,
        a2_inner.x + 2,
        a2_inner.y + 2
    )));
    assert_eq!(
        app.transcript_viewport("a2").scroll_offset(),
        initial_a2_scroll
    );
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::ScrollUp,
        a2_inner.x + 2,
        a2_inner.y + 2
    )));
    assert_eq!(app.active_thread_id(), "a1");
    assert_eq!(app.split.focused_pane, SlotId::Slot2);

    // Re-draw so a2_hit reflects scroll_offset=3
    draw_frame_mut(&mut term, &mut app).unwrap();
    let a2_hit = app.split.hit_for_slot(SlotId::Slot3).unwrap().clone();
    let a2_inner = a2_hit.content_inner.unwrap();

    // 3. Find row in a2's visible inner area containing "alpha_word_" for double-click & drag & triple-click
    let buf = term.backend().buffer();
    let mut target_row_y = None;
    let mut word_col_x = None;
    for y in a2_inner.y..(a2_inner.y + a2_inner.height) {
        let row_str: String = (a2_inner.x..(a2_inner.x + a2_inner.width))
            .map(|x| buf[(x, y)].symbol().to_string())
            .collect();
        if let Some(byte_idx) = row_str.find("alpha_word_") {
            let char_col = row_str[..byte_idx].chars().count() as u16;
            target_row_y = Some(y);
            word_col_x = Some(a2_inner.x + char_col + 2);
            break;
        }
    }
    let y = target_row_y.expect("expected alpha_word_ visible in a2");
    let x = word_col_x.unwrap();

    // Clean single-click in unfocused pane a2 defers focus until Up(Left), then preserves double/triple-click chain
    app.interaction.last_copied_text = None;
    assert!(app.handle_mouse_event(mouse(MouseEventKind::Down(MouseButton::Left), x, y)));
    assert_eq!(app.active_thread_id(), "a1", "Down must defer focus");
    assert_eq!(app.split.focused_pane, SlotId::Slot2);
    assert!(app.handle_mouse_event(mouse(MouseEventKind::Up(MouseButton::Left), x, y)));
    assert_eq!(app.active_thread_id(), "a2", "clean click Up focuses a2");
    assert_eq!(app.split.focused_pane, SlotId::Slot3);
    assert_eq!(app.focused_pane(), FocusedPane::Composer);
    assert!(app.interaction.last_copied_text.is_none());

    // Double-click marks word without auto-copying; Ctrl+C copies and clears selection
    assert!(app.handle_mouse_event(mouse(MouseEventKind::Down(MouseButton::Left), x, y)));
    assert!(
        app.interaction.last_copied_text.is_none(),
        "double-click must not auto-copy"
    );
    assert_eq!(app.split.selection_slot, Some(SlotId::Slot3));
    let marked_word = app
        .interaction
        .pane_selection
        .as_ref()
        .and_then(|s| s.selected_text.as_deref())
        .expect("double-click marked word");
    assert!(
        marked_word.starts_with("alpha_word_"),
        "expected alpha_word_*, got {marked_word:?}"
    );
    assert!(app.handle_key_event(ctrl('c')));
    let copied_word = app
        .interaction
        .last_copied_text
        .clone()
        .expect("Ctrl+C copied word");
    assert!(
        copied_word.starts_with("alpha_word_"),
        "expected alpha_word_*, got {copied_word:?}"
    );
    assert!(app.interaction.pane_selection.is_none());
    assert_eq!(app.split.selection_slot, None);

    // Triple-click in a2 marks the entire line without auto-copying; Ctrl+Shift+C copies it
    app.interaction.last_copied_text = None;
    assert!(app.handle_mouse_event(mouse(MouseEventKind::Down(MouseButton::Left), x, y)));
    assert!(app.handle_mouse_event(mouse(MouseEventKind::Up(MouseButton::Left), x, y)));
    assert!(app.handle_mouse_event(mouse(MouseEventKind::Down(MouseButton::Left), x, y)));
    assert!(app.handle_mouse_event(mouse(MouseEventKind::Down(MouseButton::Left), x, y)));
    assert!(
        app.interaction.last_copied_text.is_none(),
        "triple-click must not auto-copy"
    );
    assert!(app.handle_key_event(KeyEvent::new(
        KeyCode::Char('C'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT
    )));
    let copied_line = app
        .interaction
        .last_copied_text
        .clone()
        .expect("Ctrl+Shift+C copied line");
    assert!(
        copied_line.contains("line_") && copied_line.contains("tail"),
        "expected full line, got {copied_line:?}"
    );

    // Focus a1, then drag selection across unfocused a2: marks text without stealing focus or moving Composer
    let a1_comp = a1_hit.composer_inner.unwrap();
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        a1_comp.x + 1,
        a1_comp.y
    )));
    assert_eq!(app.active_thread_id(), "a1");
    assert_eq!(app.split.focused_pane, SlotId::Slot2);
    draw_frame_mut(&mut term, &mut app).unwrap();
    let a2_hit = app.split.hit_for_slot(SlotId::Slot3).unwrap().clone();
    let a2_inner = a2_hit.content_inner.unwrap();
    let drag_start_x = a2_inner.x;
    app.interaction.last_copied_text = None;
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        drag_start_x,
        y
    )));
    assert_eq!(app.active_thread_id(), "a1");
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        drag_start_x + 6,
        y
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        drag_start_x + 6,
        y
    )));
    assert_eq!(
        app.active_thread_id(),
        "a1",
        "drag on unfocused pane must not steal focus"
    );
    assert_eq!(app.split.focused_pane, SlotId::Slot2);
    assert!(
        app.interaction.last_copied_text.is_none(),
        "drag release must not auto-copy"
    );
    assert_eq!(app.split.selection_slot, Some(SlotId::Slot3));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Right),
        drag_start_x + 2,
        y
    )));
    let dragged = app
        .interaction
        .last_copied_text
        .clone()
        .expect("right-click copied dragged text");
    assert_eq!(
        dragged.chars().count(),
        7,
        "expected 7 chars inclusive, got {dragged:?}"
    );
    assert!(app.interaction.pane_selection.is_none());

    // Clicking inside Composer enters/keeps WRITE Composer mode; clicking Shell s1 enters Terminal on Up
    let a1_comp = a1_hit.composer_inner.unwrap();
    app.set_focus(FocusedPane::Tree);
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        a1_comp.x + 1,
        a1_comp.y
    )));
    assert_eq!(app.active_thread_id(), "a1");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        s1_inner.x + 1,
        s1_inner.y + 1
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        s1_inner.x + 1,
        s1_inner.y + 1
    )));
    assert_eq!(app.active_thread_id(), "s1");
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
}

#[derive(Default)]
struct SplitPtyEngineMock {
    resizes: Mutex<Vec<(String, u16, u16)>>,
    event_tx: Mutex<Option<mpsc::UnboundedSender<TuiEngineEvent>>>,
}

#[async_trait]
impl TuiEnginePort for SplitPtyEngineMock {
    async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.event_tx.lock().unwrap() = Some(tx);
        Ok(rx)
    }

    async fn hydrate_session(&self) -> io::Result<HydratedSession> {
        Ok(HydratedSession {
            active_thread_id: "s2".to_string(),
            threads: vec![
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
        })
    }

    async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
        Ok(vec![
            make_meta("s1", None, ThreadKind::Terminal),
            make_meta("s2", None, ThreadKind::Terminal),
        ])
    }

    async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
        Ok(())
    }

    async fn fork_thread(&self, _source_id: &str, _title: &str) -> io::Result<String> {
        Ok("fork".to_string())
    }

    async fn merge_thread(&self, _source_id: &str, _target_id: &str) -> io::Result<()> {
        Ok(())
    }

    async fn resolve_permission(&self, _request_id: &str, _approved: bool) -> io::Result<()> {
        Ok(())
    }

    async fn pty_resize(&self, thread_id: &str, rows: u16, cols: u16) -> io::Result<()> {
        self.resizes
            .lock()
            .unwrap()
            .push((thread_id.to_string(), rows, cols));
        Ok(())
    }

    async fn pty_snapshot(
        &self,
        thread_id: &str,
        rows: u16,
        cols: u16,
    ) -> io::Result<PtyScreenSnapshot> {
        Ok(make_snapshot(
            &[&format!("init {thread_id} {cols}x{rows}")],
            rows,
            cols,
        ))
    }
}

#[test]
fn multi_shell_pty_resize_and_live_snapshots_and_unpin_restore_single_size() {
    let mut app = build_multi_pane_app();
    let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();

    // Start on s2 (single-pane Terminal)
    app.request_activate_thread("s2", true);
    draw_frame_mut(&mut term, &mut app).unwrap();
    let single_s2_size = app
        .thread_store
        .last_pty_sizes
        .get("s2")
        .copied()
        .expect("single s2 size");
    app.pending_actions.clear();

    // Pin s1 to Left (slot 0) while s2 stays on Active Stage (slot 1)
    app.execute_sidebar_command(":pin s1 1");
    draw_frame_mut(&mut term, &mut app).unwrap();

    let s1_hit = app.split.hit_for_slot(SlotId::Slot1).unwrap().clone();
    let s2_hit = app.split.hit_for_slot(SlotId::Slot2).unwrap().clone();
    let s1_inner = s1_hit.content_inner.unwrap();
    let s2_inner = s2_hit.content_inner.unwrap();
    assert!(s1_inner.width < single_s2_size.1);
    assert!(s2_inner.width < single_s2_size.1);

    // Both s1 AND s2 must have received PtyResize with their exact tiled inner (rows, cols)
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::PtyResize { thread_id, rows, cols }
            if thread_id == "s1" && *rows == s1_inner.height && *cols == s1_inner.width
    )));
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::PtyResize { thread_id, rows, cols }
            if thread_id == "s2" && *rows == s2_inner.height && *cols == s2_inner.width
    )));
    app.pending_actions.clear();

    // Stream live PtyScreenUpdated for BOTH s1 and s2 simultaneously and verify both render
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PtyScreenUpdated {
            thread_id: "s1".to_string(),
            snapshot: make_snapshot(
                &["PINNED_SHELL_LIVE_OUTPUT"],
                s1_inner.height,
                s1_inner.width,
            ),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PtyScreenUpdated {
            thread_id: "s2".to_string(),
            snapshot: make_snapshot(
                &["STAGE_SHELL_LIVE_OUTPUT"],
                s2_inner.height,
                s2_inner.width,
            ),
        },
    );
    draw_frame_mut(&mut term, &mut app).unwrap();
    let s1_text = render_rect(&term, s1_hit.outer_rect);
    let s2_text = render_rect(&term, s2_hit.outer_rect);
    assert!(s1_text.contains("📌"), "{s1_text}");
    assert!(s1_text.contains("PINNED_SHELL_LIVE_OUTPUT"), "{s1_text}");
    assert!(s2_text.contains("STAGE_SHELL_LIVE_OUTPUT"), "{s2_text}");

    // Terminal Resize event updates BOTH tiled Shell panes
    handle_event(&mut app, Event::Resize(150, 36)).unwrap();
    let resize_s1: Vec<_> = app
        .pending_actions
        .iter()
        .filter(|a| matches!(a, AppAction::PtyResize { thread_id, .. } if thread_id == "s1"))
        .collect();
    let resize_s2: Vec<_> = app
        .pending_actions
        .iter()
        .filter(|a| matches!(a, AppAction::PtyResize { thread_id, .. } if thread_id == "s2"))
        .collect();
    assert_eq!(resize_s1.len(), 1);
    assert_eq!(resize_s2.len(), 1);
    app.pending_actions.clear();

    // Resize TestBackend back to (120, 30) and unpin s1 -> s2 resizes back to single_s2_size!
    let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
    handle_event(&mut app, Event::Resize(120, 30)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    app.pending_actions.clear();

    app.execute_sidebar_command(":unpin s1");
    assert!(!app.split.is_split());
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::PtyResize { thread_id, rows, cols }
            if thread_id == "s2" && *rows == single_s2_size.0 && *cols == single_s2_size.1
    )));
}

#[tokio::test]
async fn runner_dispatches_per_pane_pty_resizes_for_pinned_and_active_shells() {
    let engine = Arc::new(SplitPtyEngineMock::default());
    let (key_tx, key_rx) = mpsc::unbounded_channel::<Event>();
    let mut app = App::new();
    let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();

    // Queue pinning s1, a small tick wait, then quit
    let tx_clone = key_tx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        // Enter MANAGE, select s1 (first or navigate), or use Command Palette ':pin s1 1'
        let _ = tx_clone.send(Event::Key(ctrl('g')));
        let _ = tx_clone.send(Event::Key(key(KeyCode::Char(':'))));
        for ch in "pin s1 1".chars() {
            let _ = tx_clone.send(Event::Key(key(KeyCode::Char(ch))));
        }
        let _ = tx_clone.send(Event::Key(key(KeyCode::Enter)));
        tokio::time::sleep(Duration::from_millis(60)).await;
        // Already in MANAGE (Tree); press ':' -> 'quit' or Ctrl+C + 'y' to confirm quit
        let _ = tx_clone.send(Event::Key(ctrl('c')));
        let _ = tx_clone.send(Event::Key(key(KeyCode::Char('y'))));
    });

    app.interaction.last_frame_area = Some(Rect::new(0, 0, 120, 30));
    timeout(
        Duration::from_secs(3),
        run_with_engine_events(&mut term, app, engine.clone(), key_rx),
    )
    .await
    .expect("runner finished")
    .expect("runner ok");

    let resizes = engine.resizes.lock().unwrap().clone();
    assert!(
        resizes.iter().any(|(tid, _, _)| tid == "s1"),
        "expected PtyResize for pinned s1: {resizes:?}"
    );
    assert!(
        resizes.iter().any(|(tid, _, _)| tid == "s2"),
        "expected PtyResize for stage s2: {resizes:?}"
    );
}

#[test]
fn pin_modal_preserves_stage_and_existing_pins_across_all_transitions() {
    // 1. User bug report: Stage(a1) on Left, #1(a2) on Right -> pin #2(a3) Top-Right keeps a1 Left, puts a3 TR and a2 BR
    let mut app_tr = build_multi_pane_app();
    app_tr.set_focus(FocusedPane::Tree);
    select_thread_in_tree(&mut app_tr, "a2");
    assert!(app_tr.handle_key_event(key(KeyCode::Char('p'))));
    assert!(app_tr.handle_key_event(key(KeyCode::Char('2')))); // Right (Stage | Pin)
    assert_eq!(app_tr.split.stage_slot, 0);
    assert_eq!(app_tr.split.thread_at_slot(0), Some("a1"));
    assert_eq!(app_tr.split.thread_at_slot(1), Some("a2"));

    select_thread_in_tree(&mut app_tr, "a3");
    assert!(app_tr.handle_key_event(key(KeyCode::Char('p'))));
    {
        let modal = app_tr.pin_slot_picker().unwrap();
        assert_eq!(modal.options[0].title, "1+2 · Top-Right");
        assert!(modal.options[0].ascii_preview[1].contains("STG"));
        assert!(modal.options[0].ascii_preview[1].contains("NEW"));
        assert!(modal.options[0].ascii_preview[3].contains("#1"));
        assert_eq!(modal.options[1].title, "1+2 · Bottom-Right");
        assert!(modal.options[1].ascii_preview[1].contains("STG"));
        assert!(modal.options[1].ascii_preview[1].contains("#1"));
        assert!(modal.options[1].ascii_preview[3].contains("NEW"));
    }
    assert!(app_tr.handle_key_event(key(KeyCode::Char('1'))));
    assert_eq!(app_tr.split.layout, SplitLayout::ThreeLeftOneRightTwo);
    assert_eq!(app_tr.split.stage_slot, 0);
    assert_eq!(app_tr.split.thread_at_slot(0), Some("a1"));
    assert_eq!(app_tr.split.thread_at_slot(1), Some("a3"));
    assert_eq!(app_tr.split.thread_at_slot(2), Some("a2"));

    // 2. Pin #2(a3) Bottom-Right from L=a1(STG) | R=a2(#1) -> slot 0 = a1, slot 1 = a2, slot 2 = a3
    let mut app_br = build_multi_pane_app();
    app_br.execute_sidebar_command(":pin a2 2");
    app_br.execute_sidebar_command(":pin a3 2");
    assert_eq!(app_br.split.layout, SplitLayout::ThreeLeftOneRightTwo);
    assert_eq!(app_br.split.thread_at_slot(0), Some("a1"));
    assert_eq!(app_br.split.thread_at_slot(1), Some("a2"));
    assert_eq!(app_br.split.thread_at_slot(2), Some("a3"));

    // 3. 2 -> 3 (FourGrid) from 1+2 with L=#1(a2), TR=#2(a3), BR=STG(a1) -> [1] Top-Left keeps a3 TR, a2 BL, a1 BR
    let mut app_grid_12 = build_multi_pane_app();
    app_grid_12.execute_sidebar_command(":pin a2 1"); // L=a2(#1), R=a1(STG)
    app_grid_12.execute_sidebar_command(":pin a3 1"); // L=a2(#1), TR=a3(#2), BR=a1(STG)
    app_grid_12.execute_sidebar_command(":pin a4 1"); // 2x2 Top-Left -> [a4, a3, a2, a1]
    assert_eq!(app_grid_12.split.layout, SplitLayout::FourGrid);
    assert_eq!(app_grid_12.split.thread_at_slot(0), Some("a4"));
    assert_eq!(app_grid_12.split.thread_at_slot(1), Some("a3"));
    assert_eq!(app_grid_12.split.thread_at_slot(2), Some("a2"));
    assert_eq!(app_grid_12.split.thread_at_slot(3), Some("a1"));

    // 4. 2 -> 3 (FourGrid) from 2+1 with TL=STG(a1), BL=#1(a2), R=#2(a3) -> [4] Bottom-Right gives [a1, a3, a2, a4]
    let mut app_grid_21 = build_multi_pane_app();
    app_grid_21.execute_sidebar_command(":pin a2 2"); // L=a1(STG), R=a2(#1)
    app_grid_21.execute_sidebar_command(":pin a3 4"); // TL=a1(STG), BL=a3(#1), R=a2(#2)
    assert_eq!(app_grid_21.split.layout, SplitLayout::ThreeLeftTwoRightOne);
    assert_eq!(app_grid_21.split.thread_at_slot(0), Some("a1"));
    assert_eq!(app_grid_21.split.thread_at_slot(1), Some("a3"));
    assert_eq!(app_grid_21.split.thread_at_slot(2), Some("a2"));
    app_grid_21.execute_sidebar_command(":pin a4 4"); // 2x2 Bottom-Right -> [a1, a2, a3, a4]
    assert_eq!(app_grid_21.split.layout, SplitLayout::FourGrid);
    assert_eq!(app_grid_21.split.thread_at_slot(0), Some("a1"));
    assert_eq!(app_grid_21.split.thread_at_slot(1), Some("a2"));
    assert_eq!(app_grid_21.split.thread_at_slot(2), Some("a3"));
    assert_eq!(app_grid_21.split.thread_at_slot(3), Some("a4"));

    // 5. 3 -> 2 collapse from 2+1 with Stage at Bottom-Left (stage_slot == 1 -> 0)
    let mut app_collapse = build_multi_pane_app();
    app_collapse.execute_sidebar_command(":pin a2 2"); // L=a1(STG), R=a2(#1)
    app_collapse.execute_sidebar_command(":pin a3 3"); // TL=a3(#1), BL=a1(STG), R=a2(#2)
    assert_eq!(app_collapse.split.stage_slot, 1);
    app_collapse.execute_sidebar_command(":unpin a3");
    assert_eq!(app_collapse.split.layout, SplitLayout::TwoEqual);
    assert_eq!(app_collapse.split.stage_slot, 0);
    assert_eq!(app_collapse.split.thread_at_slot(0), Some("a1"));
    assert_eq!(app_collapse.split.thread_at_slot(1), Some("a2"));
}

#[test]
fn three_pin_auto_demounts_stage_reclaims_half_resizes_shell_and_mounts_on_stage_or_preview() {
    let mut app = build_multi_pane_app();
    // 1. Right-column Stage (BR, slot 3): TL=a2(#1), TR=s1(#2, Shell), BL=a3(#3), BR=a1(STG)
    app.execute_sidebar_command(":pin a2 1");
    app.execute_sidebar_command(":pin s1 1");
    app.execute_sidebar_command(":pin a3 3");
    assert_eq!(app.split.layout, SplitLayout::FourGrid);
    assert_eq!(app.split.stage_slot, 3);
    assert_eq!(app.split.focused_pane, SlotId::Slot3); // pinned a3 focused -> Stage demounted!

    app.thread_store
        .pty_screens
        .insert("s1".to_string(), make_snapshot(&["shell_ready"], 24, 40));

    let mut term = Terminal::new(TestBackend::new(140, 33)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();

    // Demounted: 3 visible panes, partner s1 (Slot2) takes full right half (1/2), a2 & a3 take 1/4 each
    assert_eq!(app.split.rendered_panes.len(), 3);
    assert!(app.split.hit_for_slot(SlotId::Slot4).is_none());
    let s1_demounted = app.split.hit_for_slot(SlotId::Slot2).unwrap().clone();
    let a2_demounted = app.split.hit_for_slot(SlotId::Slot1).unwrap().clone();
    let a3_demounted = app.split.hit_for_slot(SlotId::Slot3).unwrap().clone();
    assert_eq!(
        s1_demounted.outer_rect.height,
        a2_demounted.outer_rect.height + a3_demounted.outer_rect.height
    );
    let half_inner = s1_demounted.content_inner.unwrap();
    let status_demounted = render_rect(&term, Rect::new(0, 32, 140, 1));
    assert!(status_demounted.contains("split 2+1"), "{status_demounted}");

    // 2. Focus unpinned thread a1 -> Stage mounts (2x2), partner s1 shrinks to 1/4 & queues PtyResize
    app.pending_actions.clear();
    assert!(app.request_activate_thread("a1", true));
    assert_eq!(app.split.focused_pane, SlotId::Slot4);
    draw_frame_mut(&mut term, &mut app).unwrap();

    assert_eq!(app.split.rendered_panes.len(), 4);
    let s1_mounted = app.split.hit_for_slot(SlotId::Slot2).unwrap().clone();
    let stage_mounted = app.split.hit_for_slot(SlotId::Slot4).unwrap().clone();
    assert_eq!(
        s1_mounted.outer_rect.height,
        stage_mounted.outer_rect.height
    );
    let quarter_inner = s1_mounted.content_inner.unwrap();
    assert!(quarter_inner.height < half_inner.height);
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::PtyResize { thread_id, rows, cols }
            if thread_id == "s1" && *rows == quarter_inner.height && *cols == quarter_inner.width
    )));
    let status_mounted = render_rect(&term, Rect::new(0, 32, 140, 1));
    assert!(status_mounted.contains("split 2×2"), "{status_mounted}");

    // 3. Return focus to pinned s1 via Ctrl+Shift+Up -> Stage demounts again!
    app.pending_actions.clear();
    assert!(app.handle_key_event(KeyEvent::new(
        KeyCode::Up,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT
    )));
    assert_eq!(app.split.focused_pane, SlotId::Slot2);
    assert_eq!(app.active_thread_id(), "s1");
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_eq!(app.split.rendered_panes.len(), 3);
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::PtyResize { thread_id, rows, cols }
            if thread_id == "s1" && *rows == half_inner.height && *cols == half_inner.width
    )));

    // 4. Enter MANAGE · GREIN on pinned s1 -> Stage stays demounted; hover unpinned a4 -> Stage mounts (2x2) temporarily!
    assert!(app.handle_key_event(ctrl('g')));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_eq!(app.split.rendered_panes.len(), 3);

    app.pending_actions.clear();
    select_thread_in_tree(&mut app, "a4");
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_eq!(app.split.rendered_panes.len(), 4);
    let preview_hit = app.split.hit_for_slot(SlotId::Slot4).unwrap().clone();
    assert!(preview_hit.is_preview);
    let preview_text = render_rect(&term, preview_hit.outer_rect);
    assert!(
        preview_text.contains("Delta response ready"),
        "{preview_text}"
    );
    let status_preview = render_rect(&term, Rect::new(0, 32, 140, 1));
    assert!(status_preview.contains("split 2×2"), "{status_preview}");
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::PtyResize { thread_id, rows, cols }
            if thread_id == "s1" && *rows == quarter_inner.height && *cols == quarter_inner.width
    )));

    // 5. Hover pinned s1 and press Enter to return to WRITE -> Stage demounts and s1 expands back to 1/2!
    app.pending_actions.clear();
    select_thread_in_tree(&mut app, "s1");
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_eq!(app.split.rendered_panes.len(), 3);
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::PtyResize { thread_id, rows, cols }
            if thread_id == "s1" && *rows == half_inner.height && *cols == half_inner.width
    )));

    // 6. Open Worktrees view (Tab from MANAGE) -> mounts Stage for Diff preview; Tab + Enter back to pinned -> demounts!
    assert!(app.handle_key_event(ctrl('g')));
    assert!(app.handle_key_event(key(KeyCode::Tab)));
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_eq!(app.split.rendered_panes.len(), 4);
    assert_eq!(
        app.split.hit_for_slot(SlotId::Slot4).unwrap().kind,
        SplitPaneKind::WorktreeDiff
    );
    assert!(app.handle_key_event(key(KeyCode::Esc))); // exits Worktrees back to pinned WRITE
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert_eq!(app.split.rendered_panes.len(), 3);

    // 7. Left-column Stage (TL, slot 0): status bar shows `split 1+2` when demounted
    let mut left_app = build_multi_pane_app();
    left_app.execute_sidebar_command(":pin a2 2"); // L=a1(STG), R=a2(#1)
    left_app.execute_sidebar_command(":pin a3 2"); // L=a1(STG), TR=a2(#1), BR=a3(#2)
    left_app.execute_sidebar_command(":pin s1 3"); // TL=a1(STG), TR=a2(#1), BL=s1(#2), BR=a3(#3)
    assert_eq!(left_app.split.stage_slot, 0);
    assert_eq!(left_app.split.focused_pane, SlotId::Slot3);
    draw_frame_mut(&mut term, &mut left_app).unwrap();
    assert_eq!(left_app.split.rendered_panes.len(), 3);
    assert!(left_app.split.hit_for_slot(SlotId::Slot1).is_none());
    let s1_left = left_app.split.hit_for_slot(SlotId::Slot3).unwrap().clone();
    let a2_left = left_app.split.hit_for_slot(SlotId::Slot2).unwrap().clone();
    let a3_left = left_app.split.hit_for_slot(SlotId::Slot4).unwrap().clone();
    assert_eq!(
        s1_left.outer_rect.height,
        a2_left.outer_rect.height + a3_left.outer_rect.height
    );
    let status_left = render_rect(&term, Rect::new(0, 32, 140, 1));
    assert!(status_left.contains("split 1+2"), "{status_left}");
}
