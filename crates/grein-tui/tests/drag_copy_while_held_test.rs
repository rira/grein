use std::sync::{Arc, Mutex};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::ThreadKind;
use grein_tui::app::{App, FocusedPane, ThreadItem};
use grein_tui::engine_port::{
    PtyCell, PtyMouseEncoding, PtyMouseMode, PtyScreenSnapshot, ThreadMeta,
};
use grein_tui::render::render_app_mut;
use grein_tui::split::SlotId;
use grein_tui::{ClipboardPort, TuiServices};
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::text::Span;
use ratatui::Terminal;

struct RecordingClipboard {
    copies: Mutex<Vec<String>>,
}

impl RecordingClipboard {
    fn new() -> Self {
        Self {
            copies: Mutex::new(Vec::new()),
        }
    }

    fn copies(&self) -> Vec<String> {
        self.copies.lock().unwrap().clone()
    }
}

impl ClipboardPort for RecordingClipboard {
    fn copy(&self, text: &str) -> Result<String, String> {
        self.copies.lock().unwrap().push(text.to_string());
        Ok("test-clip".to_string())
    }

    fn read_clipboard(&self) -> Result<String, String> {
        Ok(String::new())
    }

    fn read_primary(&self) -> Result<String, String> {
        Ok(String::new())
    }
}

fn mouse(kind: MouseEventKind, column: u16, row: u16, modifiers: KeyModifiers) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers,
    }
}

fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

fn make_meta(id: &str, parent: Option<&str>, kind: ThreadKind) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        parent_thread_id: parent.map(str::to_string),
        kind,
        ..ThreadMeta::default()
    }
}

fn pty_row_from_str(text: &str, total_cols: usize) -> Vec<PtyCell> {
    let mut row = Vec::with_capacity(total_cols);
    for ch in text.chars() {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        let w = Span::raw(&*s).width();
        row.push(PtyCell {
            contents: s.to_string(),
            ..PtyCell::default()
        });
        if w == 2 {
            row.push(PtyCell {
                contents: String::new(),
                is_wide_continuation: true,
                ..PtyCell::default()
            });
        }
    }
    while row.len() < total_cols {
        row.push(PtyCell::default());
    }
    row
}

fn make_pty_snapshot(
    lines: &[&str],
    rows: u16,
    cols: u16,
    mode: PtyMouseMode,
) -> PtyScreenSnapshot {
    let mut cells = vec![vec![PtyCell::default(); cols as usize]; rows as usize];
    for (r, line) in lines.iter().enumerate() {
        if r >= rows as usize {
            break;
        }
        cells[r] = pty_row_from_str(line, cols as usize);
    }
    PtyScreenSnapshot {
        rows,
        cols,
        cells,
        row_wrapped: vec![false; rows as usize],
        mouse_protocol_mode: mode,
        mouse_protocol_encoding: PtyMouseEncoding::Sgr,
        ..PtyScreenSnapshot::default()
    }
}

fn draw(terminal: &mut Terminal<TestBackend>, app: &mut App) {
    terminal.draw(|f| render_app_mut(f, app)).unwrap();
}

fn build_app() -> (App, Arc<RecordingClipboard>) {
    let clip = Arc::new(RecordingClipboard::new());
    let mut app = App::with_services(TuiServices::default().with_clipboard(clip.clone()));
    app.thread_store.active_thread_id = "a1".to_string();
    app.thread_store.threads = vec![
        ThreadItem {
            id: "a1".to_string(),
            title: "Alpha".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "a2".to_string(),
            title: "Beta".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "s1".to_string(),
            title: "Shell".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
    ];
    app.thread_store
        .thread_meta
        .insert("a1".to_string(), make_meta("a1", None, ThreadKind::Agent));
    app.thread_store.thread_meta.insert(
        "a2".to_string(),
        make_meta("a2", Some("a1"), ThreadKind::Agent),
    );
    app.thread_store.thread_meta.insert(
        "s1".to_string(),
        make_meta("s1", Some("a1"), ThreadKind::Terminal),
    );
    app.thread_store.active_transcript_md =
        "## Assistant\nalpha_token beta_token gamma\nsecond_line_here\n".to_string();
    app.thread_store.thread_transcripts.insert(
        "a1".to_string(),
        app.thread_store.active_transcript_md.clone(),
    );
    app.thread_store.thread_transcripts.insert(
        "a2".to_string(),
        "## Assistant\nbeta_pane_alpha beta_pane_word\nsecond_beta_line\n".to_string(),
    );
    app.sync_anchors();
    app.select_active_thread_in_tree();
    app.set_focus(FocusedPane::Composer);
    (app, clip)
}

fn find_text_in_rect(term: &Terminal<TestBackend>, rect: Rect, needle: &str) -> (u16, u16) {
    let buf = term.backend().buffer();
    for y in rect.top()..rect.bottom() {
        let row_str: String = (rect.left()..rect.right())
            .map(|x| buf[(x, y)].symbol().to_string())
            .collect();
        if let Some(byte_idx) = row_str.find(needle) {
            let col = row_str[..byte_idx].chars().count() as u16;
            return (rect.left() + col, y);
        }
    }
    panic!("missing {needle:?} in {rect:?}");
}

#[test]
fn single_pane_mid_drag_cmd_c_and_ctrl_shift_c_copy_and_suppress_trailing_mouse() {
    let (mut app, clip) = build_app();
    let mut term = Terminal::new(TestBackend::new(90, 24)).unwrap();
    draw(&mut term, &mut app);

    let right_inner = app.interaction.pane_rects.right_inner.unwrap();
    let (alpha_x, vis_y) = find_text_in_rect(&term, right_inner, "alpha_token");

    // 1. Transcript mid-drag Cmd+C copies live selection, clears selection, and swallows trailing Drag/Up
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        alpha_x,
        vis_y,
        KeyModifiers::NONE,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        alpha_x + "alpha_token".len() as u16 - 1,
        vis_y,
        KeyModifiers::NONE,
    )));
    assert!(app
        .interaction
        .pane_selection
        .as_ref()
        .is_some_and(|s| s.dragging));
    assert!(app.has_copyable_selection());

    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::SUPER)));
    assert_eq!(clip.copies(), vec!["alpha_token".to_string()]);
    assert!(app.interaction.pane_selection.is_none());
    assert!(app.interaction.suppress_drag_until_up);

    // Trailing Drag(Left) is swallowed without creating a selection
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        alpha_x + 15,
        vis_y,
        KeyModifiers::NONE,
    )));
    assert!(app.interaction.pane_selection.is_none());
    assert!(app.interaction.suppress_drag_until_up);

    // Trailing Up(Left) is swallowed and clears suppress_drag_until_up
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        alpha_x + 15,
        vis_y,
        KeyModifiers::NONE,
    )));
    assert!(app.interaction.pane_selection.is_none());
    assert!(!app.interaction.suppress_drag_until_up);

    // 2. Live Terminal with mouse protocol enabled: mid-drag Ctrl+Shift+C copies live PTY text
    // and suppresses trailing Drag/Up without leaking SGR mouse sequences to PTY.
    app.switch_thread("s1");
    draw(&mut term, &mut app);
    let term_inner = app.interaction.pane_rects.right_inner.unwrap();
    app.thread_store.pty_screens.insert(
        "s1".to_string(),
        make_pty_snapshot(
            &["echo pty_mid_drag"],
            term_inner.height,
            term_inner.width,
            PtyMouseMode::PressRelease,
        ),
    );
    draw(&mut term, &mut app);
    app.pending_actions.clear();

    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        term_inner.x + 5,
        term_inner.y,
        KeyModifiers::ALT,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        term_inner.x + 16,
        term_inner.y,
        KeyModifiers::NONE,
    )));
    assert!(app
        .interaction
        .pane_selection
        .as_ref()
        .is_some_and(|s| s.dragging));
    assert!(app.has_copyable_selection());

    assert!(app.handle_key_event(key(
        KeyCode::Char('C'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    )));
    assert_eq!(
        clip.copies().last().map(String::as_str),
        Some("pty_mid_drag")
    );
    assert!(app.interaction.pane_selection.is_none());
    assert!(app.interaction.suppress_drag_until_up);
    assert!(app.pending_actions.is_empty());

    // Trailing Drag(Left) and Up(Left) must NOT leak to PTY
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        term_inner.x + 18,
        term_inner.y,
        KeyModifiers::NONE,
    )));
    assert!(app.pending_actions.is_empty());
    assert!(app.interaction.suppress_drag_until_up);

    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        term_inner.x + 18,
        term_inner.y,
        KeyModifiers::NONE,
    )));
    assert!(app.pending_actions.is_empty());
    assert!(!app.interaction.suppress_drag_until_up);

    // 3. Lost Up(Left) self-heals on next Down(Left)
    app.switch_thread("a1");
    draw(&mut term, &mut app);
    let right_inner = app.interaction.pane_rects.right_inner.unwrap();
    let (beta_x, beta_y) = find_text_in_rect(&term, right_inner, "beta_token");

    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        beta_x,
        beta_y,
        KeyModifiers::NONE,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        beta_x + "beta_token".len() as u16 - 1,
        beta_y,
        KeyModifiers::NONE,
    )));
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::SUPER)));
    assert_eq!(clip.copies().last().map(String::as_str), Some("beta_token"));
    assert!(app.interaction.suppress_drag_until_up);

    // Skip Up(Left) and press Down(Left) directly -> self-heals suppress_drag_until_up and starts new press
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        alpha_x,
        vis_y,
        KeyModifiers::NONE,
    )));
    assert!(!app.interaction.suppress_drag_until_up);
    assert!(app
        .interaction
        .pane_selection
        .as_ref()
        .is_some_and(|s| s.dragging));
}

#[test]
fn bare_click_without_drag_motion_is_not_copyable_with_cmd_c() {
    let (mut app, clip) = build_app();
    let mut term = Terminal::new(TestBackend::new(90, 24)).unwrap();
    draw(&mut term, &mut app);

    let right_inner = app.interaction.pane_rects.right_inner.unwrap();
    let (alpha_x, vis_y) = find_text_in_rect(&term, right_inner, "alpha_token");

    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        alpha_x,
        vis_y,
        KeyModifiers::NONE,
    )));
    assert!(app
        .interaction
        .pane_selection
        .as_ref()
        .is_some_and(|s| s.dragging && !s.drag_moved));
    assert!(!app.has_copyable_selection());
    assert!(!app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::SUPER)));
    assert!(clip.copies().is_empty());
    assert!(!app.interaction.suppress_drag_until_up);
}

#[test]
fn split_pane_mid_drag_cmd_c_copies_slot_text_and_swallows_trailing_mouse_without_stealing_focus() {
    let (mut app, clip) = build_app();
    app.execute_sidebar_command(":pin a2 2");
    app.request_activate_thread("a1", true);

    let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
    draw(&mut term, &mut app);

    assert_eq!(app.split.focused_pane, SlotId::Slot1);
    assert_eq!(app.active_thread_id(), "a1");
    let a2_inner = app
        .split
        .hit_for_slot(SlotId::Slot2)
        .unwrap()
        .content_inner
        .unwrap();
    let (word_x, word_y) = find_text_in_rect(&term, a2_inner, "beta_pane_word");

    // Start drag in unfocused Slot2
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        word_x,
        word_y,
        KeyModifiers::NONE,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        word_x + "beta_pane_word".len() as u16 - 1,
        word_y,
        KeyModifiers::NONE,
    )));
    assert!(app
        .interaction
        .pane_selection
        .as_ref()
        .is_some_and(|s| s.dragging));
    assert!(app.has_copyable_selection());
    assert_eq!(app.split.selection_slot, Some(SlotId::Slot2));

    // Copy mid-drag with Cmd+C BEFORE Up(Left)
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::SUPER)));
    assert_eq!(clip.copies(), vec!["beta_pane_word".to_string()]);
    assert!(app.interaction.pane_selection.is_none());
    assert_eq!(app.split.selection_slot, None);
    assert!(app.interaction.suppress_drag_until_up);
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
    assert_eq!(app.active_thread_id(), "a1");

    // Trailing Drag(Left) and Up(Left) are swallowed and do NOT steal focus to Slot2
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        word_x + 2,
        word_y,
        KeyModifiers::NONE,
    )));
    assert!(app.interaction.pane_selection.is_none());
    assert!(app.interaction.suppress_drag_until_up);
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
    assert_eq!(app.active_thread_id(), "a1");

    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        word_x,
        word_y,
        KeyModifiers::NONE,
    )));
    assert!(app.interaction.pane_selection.is_none());
    assert!(!app.interaction.suppress_drag_until_up);
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
    assert_eq!(app.active_thread_id(), "a1");
}
