use std::sync::{Arc, Mutex};

use crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use grein_core::ThreadKind;
use grein_tui::app::{ActiveModal, App, AppAction, FocusedPane};
use grein_tui::clipboard::ClipboardPort;
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, SideQuestionContextMode, ThreadMeta, TuiEngineEvent,
};
use grein_tui::keymap::{Keymap, KeymapPreset};
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, draw_frame_mut};
use grein_tui::selection::SelectionPane;
use grein_tui::status::now_epoch_ms;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

#[derive(Default)]
struct RecordingClipboard {
    copies: Mutex<Vec<String>>,
}

impl RecordingClipboard {
    fn copies(&self) -> Vec<String> {
        self.copies.lock().unwrap().clone()
    }

    fn last(&self) -> Option<String> {
        self.copies.lock().unwrap().last().cloned()
    }
}

impl ClipboardPort for RecordingClipboard {
    fn copy(&self, text: &str) -> Result<String, String> {
        self.copies.lock().unwrap().push(text.to_string());
        Ok("memory".to_string())
    }

    fn read_clipboard(&self) -> Result<String, String> {
        Ok(self.last().unwrap_or_default())
    }

    fn read_primary(&self) -> Result<String, String> {
        Ok(String::new())
    }
}

fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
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

fn render_rect_lines(terminal: &Terminal<TestBackend>, rect: Rect) -> Vec<String> {
    let buf = terminal.backend().buffer();
    let mut lines = Vec::with_capacity(rect.height as usize);
    for y in rect.top()..rect.bottom() {
        let mut row = String::new();
        for x in rect.left()..rect.right() {
            row.push_str(buf[(x, y)].symbol());
        }
        lines.push(row);
    }
    lines
}

fn find_text_in_rect(terminal: &Terminal<TestBackend>, rect: Rect, needle: &str) -> (u16, u16) {
    let buf = terminal.backend().buffer();
    for y in rect.top()..rect.bottom() {
        let mut row = String::new();
        let mut xs = Vec::new();
        for x in rect.left()..rect.right() {
            let sym = buf[(x, y)].symbol();
            let byte_start = row.len();
            row.push_str(sym);
            xs.push((byte_start, x));
        }
        if let Some(byte_idx) = row.find(needle) {
            let col = xs
                .iter()
                .find(|(b, _)| *b >= byte_idx)
                .map(|(_, x)| *x)
                .unwrap_or(rect.left());
            return (col, y);
        }
    }
    panic!("missing {needle:?} in {rect:?}");
}

fn setup_btw_app_with_answer(answer: &str) -> (App, Arc<RecordingClipboard>) {
    let mut app = App::new();
    let clip = Arc::new(RecordingClipboard::default());
    app.services.clipboard = clip.clone();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-1".to_string(),
            threads: vec![HydratedThread {
                id: "t-1".to_string(),
                title: "Main".to_string(),
                custom_name: None,
                agent_provider: Some("agy".to_string()),
                turns: Vec::new(),
                ..HydratedThread::default()
            }],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![ThreadMeta {
                thread_id: "t-1".to_string(),
                kind: ThreadKind::Agent,
                cwd: Some("/repos/grein".to_string()),
                ..ThreadMeta::default()
            }],
        },
    );
    app.set_focus(FocusedPane::Composer);
    app.pending_actions.clear();

    app.submit_composer_prompt("/:btw explain selection");
    let qid = match app.pending_actions.pop_front() {
        Some(AppAction::SubmitSideQuestion { question_id, .. }) => question_id,
        other => panic!("expected SubmitSideQuestion, got {other:?}"),
    };
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SideQuestionCompleted {
            question_id: qid,
            acp_session_id: "acp-btw-1".to_string(),
            answer: answer.to_string(),
            context_mode: SideQuestionContextMode::Btw,
        },
    );
    app.pending_actions.clear();
    (app, clip)
}

#[test]
fn btw_drag_select_partial_text_copies_with_cmd_c_ctrl_shift_c_ctrl_c_right_click_and_mid_drag() {
    let (mut app, clip) = setup_btw_app_with_answer(
        "Prefix alpha_token middle `inline_code_fn` suffix\nSecond line gamma_word tail",
    );
    let mut term = Terminal::new(TestBackend::new(110, 26)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();

    let hit = app
        .interaction
        .side_question_modal_hit_map
        .clone()
        .expect("side_question_modal_hit_map populated");
    assert_eq!(hit.rendered_lines.len(), hit.rendered_meta.len());

    let (alpha_x, alpha_y) = find_text_in_rect(&term, hit.body_area, "alpha_token");
    let drag_select_alpha = |app: &mut App| {
        assert!(app.handle_mouse_event(mouse(
            MouseEventKind::Down(MouseButton::Left),
            alpha_x,
            alpha_y,
        )));
        assert!(app.handle_mouse_event(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            alpha_x + "alpha_token".len() as u16 - 1,
            alpha_y,
        )));
        assert!(app.handle_mouse_event(mouse(
            MouseEventKind::Up(MouseButton::Left),
            alpha_x + "alpha_token".len() as u16 - 1,
            alpha_y,
        )));
        assert!(app.has_copyable_side_question_selection());
    };

    // 1. Cmd+C copies partial selection & paints selection highlight on redraw
    drag_select_alpha(&mut app);
    draw_frame_mut(&mut term, &mut app).unwrap();
    let buf = term.backend().buffer();
    assert_eq!(
        buf[(alpha_x, alpha_y)].bg,
        app.ui_prefs.theme_palette.selection_bg
    );
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::SUPER)));
    assert_eq!(clip.last().as_deref(), Some("alpha_token"));
    assert!(!app.has_copyable_side_question_selection());
    assert_eq!(app.top_modal(), Some(ActiveModal::SideQuestion));

    // 2. Ctrl+Shift+C copies partial selection
    drag_select_alpha(&mut app);
    assert!(app.handle_key_event(key(
        KeyCode::Char('C'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    )));
    assert_eq!(clip.copies().len(), 2);
    assert_eq!(clip.last().as_deref(), Some("alpha_token"));
    assert!(!app.has_copyable_side_question_selection());

    // 3. Ctrl+C copies partial selection without closing modal
    drag_select_alpha(&mut app);
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert_eq!(clip.copies().len(), 3);
    assert_eq!(clip.last().as_deref(), Some("alpha_token"));
    assert!(!app.has_copyable_side_question_selection());
    assert_eq!(app.top_modal(), Some(ActiveModal::SideQuestion));

    // 4. Right-click copies partial selection without closing modal
    drag_select_alpha(&mut app);
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Right),
        alpha_x + 2,
        alpha_y,
    )));
    assert_eq!(clip.copies().len(), 4);
    assert_eq!(clip.last().as_deref(), Some("alpha_token"));
    assert!(!app.has_copyable_side_question_selection());
    assert_eq!(app.top_modal(), Some(ActiveModal::SideQuestion));

    // 5. Mid-drag Cmd+C before Up(Left) copies live text, sets suppress_drag_until_up, and swallows trailing Drag/Up
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        alpha_x,
        alpha_y,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        alpha_x + "alpha_token".len() as u16 - 1,
        alpha_y,
    )));
    assert!(app
        .interaction
        .pane_selection
        .as_ref()
        .is_some_and(|s| s.pane == SelectionPane::SideQuestion && s.dragging));
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::SUPER)));
    assert_eq!(clip.copies().len(), 5);
    assert_eq!(clip.last().as_deref(), Some("alpha_token"));
    assert!(app.interaction.pane_selection.is_none());
    assert!(app.interaction.suppress_drag_until_up);

    // Trailing Drag(Left) swallowed
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        alpha_x + 20,
        alpha_y,
    )));
    assert!(app.interaction.pane_selection.is_none());
    assert!(app.interaction.suppress_drag_until_up);

    // Trailing Up(Left) swallowed and resets suppress_drag_until_up
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        alpha_x + 20,
        alpha_y,
    )));
    assert!(app.interaction.pane_selection.is_none());
    assert!(!app.interaction.suppress_drag_until_up);
}

#[test]
fn btw_double_click_word_and_triple_click_line_selection() {
    let (mut app, clip) = setup_btw_app_with_answer(
        "First line alpha_word_one and `code_token`\nSecond line beta_word_two end",
    );
    let mut term = Terminal::new(TestBackend::new(110, 26)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();

    let hit = app
        .interaction
        .side_question_modal_hit_map
        .clone()
        .expect("hit map");
    let (word_x, word_y) = find_text_in_rect(&term, hit.body_area, "alpha_word_one");

    // Reset click timer far enough in the past so click 1 starts cleanly
    app.interaction.last_click_info = Some((now_epoch_ms().saturating_sub(1000), 0, 0, 1));

    // Click 1 -> Down + Up at same position clears selection but preserves last_click_info
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        word_x + 3,
        word_y,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        word_x + 3,
        word_y,
    )));
    assert!(app.interaction.pane_selection.is_none());
    assert!(app.interaction.last_click_info.is_some());

    // Click 2 within 400ms -> double-click selects whole word without auto-copying
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        word_x + 3,
        word_y,
    )));
    assert!(!app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        word_x + 3,
        word_y,
    )));
    assert!(clip.copies().is_empty(), "double-click must not auto-copy");
    let sel = app
        .interaction
        .pane_selection
        .as_ref()
        .expect("double-click selection");
    assert_eq!(sel.pane, SelectionPane::SideQuestion);
    assert_eq!(sel.selected_text.as_deref(), Some("alpha_word_one"));

    // Click 3 within 400ms -> triple-click selects entire line
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        word_x + 3,
        word_y,
    )));
    assert!(!app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        word_x + 3,
        word_y,
    )));
    assert!(clip.copies().is_empty(), "triple-click must not auto-copy");
    let sel = app
        .interaction
        .pane_selection
        .as_ref()
        .expect("triple-click selection");
    assert_eq!(sel.pane, SelectionPane::SideQuestion);
    assert_eq!(
        sel.selected_text.as_deref(),
        Some("First line alpha_word_one and code_token")
    );

    // Cmd+C copies the triple-clicked line
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::SUPER)));
    assert_eq!(
        clip.last().as_deref(),
        Some("First line alpha_word_one and code_token")
    );
}

#[test]
fn btw_no_selection_cmd_c_and_ctrl_shift_c_copy_latest_answer() {
    let (mut app, clip) = setup_btw_app_with_answer("Latest **markdown** answer");
    let mut term = Terminal::new(TestBackend::new(100, 26)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert!(!app.has_copyable_side_question_selection());

    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::SUPER)));
    assert_eq!(clip.last().as_deref(), Some("Latest **markdown** answer"));
    assert_eq!(app.top_modal(), Some(ActiveModal::SideQuestion));

    assert!(app.handle_key_event(key(
        KeyCode::Char('C'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    )));
    assert_eq!(clip.copies().len(), 2);
    assert_eq!(clip.last().as_deref(), Some("Latest **markdown** answer"));
    assert_eq!(app.top_modal(), Some(ActiveModal::SideQuestion));
}

#[test]
fn btw_esc_and_ctrl_c_clear_selection_first_then_close_on_second_press() {
    let (mut app, clip) = setup_btw_app_with_answer("Sample selectable answer text");
    let mut term = Terminal::new(TestBackend::new(100, 26)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();

    let hit = app
        .interaction
        .side_question_modal_hit_map
        .clone()
        .expect("hit map");
    let (x, y) = find_text_in_rect(&term, hit.body_area, "selectable");

    let select_word = |app: &mut App| {
        assert!(app.handle_mouse_event(mouse(
            MouseEventKind::Down(MouseButton::Left),
            x,
            y,
        )));
        assert!(app.handle_mouse_event(mouse(
            MouseEventKind::Drag(MouseButton::Left),
            x + "selectable".len() as u16 - 1,
            y,
        )));
        assert!(app.handle_mouse_event(mouse(
            MouseEventKind::Up(MouseButton::Left),
            x + "selectable".len() as u16 - 1,
            y,
        )));
        assert!(app.has_copyable_side_question_selection());
    };

    // 1. First Esc clears selection without closing modal; second Esc closes modal
    select_word(&mut app);
    assert!(app.handle_key_event(key(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(app.interaction.pane_selection.is_none());
    assert!(clip.copies().is_empty());
    assert_eq!(app.top_modal(), Some(ActiveModal::SideQuestion));

    assert!(app.handle_key_event(key(KeyCode::Esc, KeyModifiers::NONE)));
    assert_eq!(app.top_modal(), None);

    // Reopen and test Ctrl+C two-step
    let (mut app2, clip2) = setup_btw_app_with_answer("Sample selectable answer text");
    draw_frame_mut(&mut term, &mut app2).unwrap();
    let hit2 = app2
        .interaction
        .side_question_modal_hit_map
        .clone()
        .expect("hit map");
    let (x2, y2) = find_text_in_rect(&term, hit2.body_area, "selectable");
    assert!(app2.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        x2,
        y2,
    )));
    assert!(app2.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        x2 + "selectable".len() as u16 - 1,
        y2,
    )));
    assert!(app2.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        x2 + "selectable".len() as u16 - 1,
        y2,
    )));

    // First Ctrl+C copies and clears selection without closing modal
    assert!(app2.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert_eq!(clip2.last().as_deref(), Some("selectable"));
    assert!(app2.interaction.pane_selection.is_none());
    assert_eq!(app2.top_modal(), Some(ActiveModal::SideQuestion));

    // Second Ctrl+C closes modal
    assert!(app2.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert_eq!(app2.top_modal(), None);
}

#[test]
fn btw_click_outside_closes_and_clears_selection_and_hit_map() {
    let (mut app, _) = setup_btw_app_with_answer("Click outside test text");
    let mut term = Terminal::new(TestBackend::new(100, 26)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();

    let hit = app
        .interaction
        .side_question_modal_hit_map
        .clone()
        .expect("hit map");
    let (x, y) = find_text_in_rect(&term, hit.body_area, "outside");
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        x,
        y,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        x + 6,
        y,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        x + 6,
        y,
    )));
    assert!(app.has_copyable_side_question_selection());

    // Clicking inside popup_area outside body_area (e.g. input row) clears selection without closing
    let input_y = hit.body_area.bottom();
    assert!(hit.popup_area.contains(ratatui::layout::Position::new(hit.body_area.x, input_y)));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        hit.body_area.x + 1,
        input_y,
    )));
    assert!(app.interaction.pane_selection.is_none());
    assert_eq!(app.top_modal(), Some(ActiveModal::SideQuestion));

    // Re-create selection, then click outside popup_area -> closes modal, clears selection & hit map
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        x,
        y,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        x + 6,
        y,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        x + 6,
        y,
    )));
    assert!(app.has_copyable_side_question_selection());

    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        0,
        0,
    )));
    assert_eq!(app.top_modal(), None);
    assert!(app.interaction.pane_selection.is_none());
    assert!(app.interaction.side_question_modal_hit_map.is_none());

    // Redraw confirms hit_map remains None
    draw_frame_mut(&mut term, &mut app).unwrap();
    assert!(app.interaction.side_question_modal_hit_map.is_none());
}

#[test]
fn btw_footer_hints_are_os_aware_selection_aware_and_non_clipping() {
    let (mut app, _) = setup_btw_app_with_answer("Hint check answer");
    app.ui_prefs.keymap = Keymap::with_preset(KeymapPreset::MacOs);

    let mut term = Terminal::new(TestBackend::new(110, 26)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();
    let mac_idle = render_screen(&term);
    assert!(
        mac_idle.contains("Enter send · PgUp/PgDn scroll · Drag/Cmd+C/Ctrl+Y copy · Esc close"),
        "{mac_idle}"
    );

    let hit = app.interaction.side_question_modal_hit_map.clone().unwrap();
    let (x, y) = find_text_in_rect(&term, hit.body_area, "Hint");
    app.handle_mouse_event(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
    app.handle_mouse_event(mouse(MouseEventKind::Drag(MouseButton::Left), x + 3, y));
    app.handle_mouse_event(mouse(MouseEventKind::Up(MouseButton::Left), x + 3, y));

    draw_frame_mut(&mut term, &mut app).unwrap();
    let mac_sel = render_screen(&term);
    assert!(
        mac_sel.contains("Selection active · Cmd+C / Ctrl+C copy · Esc clear"),
        "{mac_sel}"
    );

    app.ui_prefs.keymap = Keymap::with_preset(KeymapPreset::Standard);
    draw_frame_mut(&mut term, &mut app).unwrap();
    let std_sel = render_screen(&term);
    assert!(
        std_sel.contains("Selection active · Ctrl+Shift+C / Ctrl+C copy · Esc clear"),
        "{std_sel}"
    );

    app.clear_pane_selection();
    draw_frame_mut(&mut term, &mut app).unwrap();
    let std_idle = render_screen(&term);
    assert!(
        std_idle.contains("Enter send · PgUp/PgDn scroll · Drag/Ctrl+Shift+C/Ctrl+Y copy · Esc close"),
        "{std_idle}"
    );

    // Narrow terminal fallback keeps footer clean inside popup borders
    let mut narrow = Terminal::new(TestBackend::new(56, 16)).unwrap();
    draw_frame_mut(&mut narrow, &mut app).unwrap();
    let narrow_hit = app.interaction.side_question_modal_hit_map.clone().unwrap();
    let popup_lines = render_rect_lines(&narrow, narrow_hit.popup_area);
    let footer_row = &popup_lines[popup_lines.len() - 2];
    assert!(footer_row.contains("copy"), "expected compact copy hint in {footer_row:?}");
}

#[test]
fn btw_wrapped_markdown_and_scrolled_body_selection_extracts_clean_text() {
    let long_para = format!(
        "StartMarker {} EndMarker\n\n{}\n\nTailMarker",
        "wrapword ".repeat(12).trim(),
        (1..=25).map(|i| format!("Line {i}")).collect::<Vec<_>>().join("\n")
    );
    let (mut app, clip) = setup_btw_app_with_answer(&long_para);
    let mut term = Terminal::new(TestBackend::new(70, 20)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();

    // Scroll to top so StartMarker / EndMarker are visible inside body_area
    app.handle_key_event(key(KeyCode::Home, KeyModifiers::NONE));
    draw_frame_mut(&mut term, &mut app).unwrap();
    let hit = app.interaction.side_question_modal_hit_map.clone().unwrap();
    assert_eq!(hit.scroll_y, 0);
    assert_eq!(hit.rendered_lines.len(), hit.rendered_meta.len());

    let (sx, sy) = find_text_in_rect(&term, hit.body_area, "StartMarker");
    let (ex, ey) = find_text_in_rect(&term, hit.body_area, "EndMarker");
    assert!(ey > sy, "expected StartMarker and EndMarker to wrap across rows");

    assert!(app.handle_mouse_event(mouse(MouseEventKind::Down(MouseButton::Left), sx, sy)));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        ex + "EndMarker".len() as u16 - 1,
        ey,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        ex + "EndMarker".len() as u16 - 1,
        ey,
    )));
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::SUPER)));
    let copied = clip.last().expect("copied wrapped selection");
    assert!(copied.starts_with("StartMarker "));
    assert!(copied.ends_with(" EndMarker"));
    assert!(!copied.contains('\n'), "soft-wrapped prose must join with spaces: {copied:?}");
}
