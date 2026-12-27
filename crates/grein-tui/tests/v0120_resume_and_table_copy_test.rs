use std::sync::{Arc, Mutex};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::ThreadKind;
use grein_tui::app::{App, TuiExitReason, TuiServices};
use grein_tui::clipboard::ClipboardPort;
use grein_tui::engine_port::{HydratedSession, HydratedThread, ThreadMeta, TuiEngineEvent};
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, draw_frame_mut};
use grein_tui::selection::extract_lines_selection;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

#[derive(Default)]
struct RecordingClipboard {
    copies: Mutex<Vec<String>>,
}

impl ClipboardPort for RecordingClipboard {
    fn copy(&self, text: &str) -> Result<String, String> {
        self.copies.lock().unwrap().push(text.to_string());
        Ok("test".to_string())
    }

    fn read_clipboard(&self) -> Result<String, String> {
        Ok(self
            .copies
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap_or_default())
    }

    fn read_primary(&self) -> Result<String, String> {
        Ok(String::new())
    }
}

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

fn setup_app(attached_to_daemon: bool, markdown: &str) -> (App, Arc<RecordingClipboard>) {
    let clip = Arc::new(RecordingClipboard::default());
    let services = TuiServices::default()
        .with_attached_to_daemon(attached_to_daemon)
        .with_clipboard(Arc::clone(&clip) as Arc<dyn ClipboardPort>);
    let mut app = App::with_services(services);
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
                agent_provider: Some("agy".to_string()),
                ..ThreadMeta::default()
            }],
        },
    );
    if !markdown.is_empty() {
        app.thread_store.active_transcript_md = markdown.to_string();
        app.thread_store
            .thread_transcripts
            .insert("t-1".to_string(), markdown.to_string());
    }
    app.pending_actions.clear();
    (app, clip)
}

#[test]
fn stale_daemon_error_in_session_picker_renders_guidance_and_reloads_on_r_or_ctrl_r() {
    let (mut app, _) = setup_app(true, "");
    let mut terminal = Terminal::new(TestBackend::new(110, 28)).unwrap();

    app.open_session_picker("", false);
    app.apply_agent_sessions_list_failed(
        "t-1",
        "running grein daemon is outdated — run /:reload --server to restart (`session.list_agent_sessions`: -32601 method not found)".to_string(),
    );

    {
        let modal = app.session_picker().expect("modal open");
        assert!(modal.stale_daemon);
        assert!(!modal.loading);
    }

    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let attached_screen = render_screen(&terminal);
    assert!(
        attached_screen.contains("Running grein daemon is outdated and does not support /:resume."),
        "{attached_screen}"
    );
    assert!(
        attached_screen.contains(
            "Press R (or Ctrl+R) to restart daemon & reconnect, or run /:reload --server."
        ),
        "{attached_screen}"
    );
    assert!(
        attached_screen.contains("R / Ctrl+R Restart daemon · Esc Close"),
        "{attached_screen}"
    );

    // Plain 'r' triggers ReloadServer when attached.
    app.handle_key_event(key(KeyCode::Char('r')));
    assert!(app.session_picker().is_none());
    assert_eq!(app.exit_reason, TuiExitReason::ReloadServer);
    assert!(app.should_quit);

    // Ctrl+R also triggers ReloadServer when attached.
    let (mut app2, _) = setup_app(true, "");
    app2.open_session_picker("", false);
    app2.apply_agent_sessions_list_failed("t-1", "RPC error -32601: Method Not Found".to_string());
    assert!(app2.session_picker().unwrap().stale_daemon);
    app2.handle_key_event(ctrl('r'));
    assert!(app2.session_picker().is_none());
    assert_eq!(app2.exit_reason, TuiExitReason::ReloadServer);
    assert!(app2.should_quit);

    // Standalone (not attached) renders manual restart hint and does NOT quit on R.
    let (mut standalone, _) = setup_app(false, "");
    standalone.open_session_picker("", false);
    standalone.apply_agent_sessions_list_failed(
        "t-1",
        "daemon appears outdated and needs to be restarted".to_string(),
    );
    draw_frame_mut(&mut terminal, &mut standalone).unwrap();
    let standalone_screen = render_screen(&terminal);
    assert!(
        standalone_screen
            .contains("Running grein daemon is outdated and does not support /:resume."),
        "{standalone_screen}"
    );
    assert!(
        standalone_screen.contains("Restart the grein daemon and retry."),
        "{standalone_screen}"
    );
    assert!(
        !standalone_screen.contains("R / Ctrl+R Restart daemon"),
        "{standalone_screen}"
    );
    standalone.handle_key_event(key(KeyCode::Char('R')));
    assert!(standalone.session_picker().is_some());
    assert!(!standalone.should_quit);
    assert_eq!(standalone.exit_reason, TuiExitReason::Quit);
}

#[test]
fn wrapped_uuid_table_cell_drag_highlights_only_cell_and_copies_unbroken_uuid() {
    let uuid = "550e8400-e29b-41d4-a716-446655440000";
    let md = format!(
        "## Assistant\n\n| ID | Status | Owner |\n| --- | --- | --- |\n| {uuid} | running | alice_bob |\n"
    );
    // Width 64 gives sidebar ~18 cols and right_inner ~44 cols, forcing UUID column to wrap.
    let (mut app, clip) = setup_app(false, &md);
    let mut terminal = Terminal::new(TestBackend::new(64, 24)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();

    let right_inner = app.interaction.pane_rects.right_inner.expect("right_inner");
    let scroll_y = app.interaction.last_transcript_scroll_y;

    let first_uuid_row = app
        .interaction
        .last_rendered_meta
        .iter()
        .position(|m| m.table_row.as_deref().is_some_and(|tr| !tr.is_continuation))
        .expect("header row");
    // Skip header row to find the first body row containing the UUID fragment.
    let body_start_row = app
        .interaction
        .last_rendered_lines
        .iter()
        .enumerate()
        .skip(first_uuid_row + 1)
        .find(|(_, l)| l.spans.iter().any(|s| s.content.contains("550e8400")))
        .map(|(idx, _)| idx)
        .expect("body start row");
    let mut body_end_row = body_start_row;
    while app
        .interaction
        .last_rendered_meta
        .get(body_end_row + 1)
        .and_then(|m| m.table_row.as_deref())
        .is_some_and(|tr| tr.is_continuation)
    {
        body_end_row += 1;
    }
    assert!(
        body_end_row > body_start_row,
        "UUID cell must wrap across multiple sublines"
    );

    let cell0 = app.interaction.last_rendered_meta[body_start_row]
        .table_row
        .as_deref()
        .unwrap()
        .cells[0]
        .clone();
    let cell1 = app.interaction.last_rendered_meta[body_start_row]
        .table_row
        .as_deref()
        .unwrap()
        .cells[1]
        .clone();
    let (cs0, ce0) = cell0.content_cols.expect("cell0 content");
    let border_between = cell0.col_end + 1;
    assert_eq!(cell1.col_start, border_between + 1);

    let vis_y_start = right_inner.y + (body_start_row - scroll_y) as u16;
    let vis_y_end = right_inner.y + (body_end_row - scroll_y) as u16;

    // Drag from start of UUID on first subline to end of UUID on last subline.
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        right_inner.x + cs0 as u16,
        vis_y_start,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        right_inner.x + ce0 as u16,
        vis_y_end,
    )));

    // Render mid-drag and verify highlighting stays strictly inside cell 0 (never touching `│` or cell 1).
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let sel_bg = app.ui_prefs.theme_palette.selection_bg;
    let buf = terminal.backend().buffer();
    for row in body_start_row..=body_end_row {
        let y = right_inner.y + (row - scroll_y) as u16;
        assert_ne!(
            buf[(right_inner.x + (cell0.col_start - 1) as u16, y)].bg,
            sel_bg,
            "left border `│` must not be highlighted at row {row}"
        );
        assert_ne!(
            buf[(right_inner.x + border_between as u16, y)].bg,
            sel_bg,
            "middle border `│` must not be highlighted at row {row}"
        );
        assert_ne!(
            buf[(right_inner.x + cell1.col_start as u16, y)].bg,
            sel_bg,
            "neighboring column must not be highlighted at row {row}"
        );
        assert_eq!(
            buf[(right_inner.x + cs0 as u16, y)].bg,
            sel_bg,
            "cell content must be highlighted at row {row}"
        );
    }

    // Finish drag -> marks UUID without auto-copying; Ctrl+C copies exact unbroken UUID.
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        right_inner.x + ce0 as u16,
        vis_y_end,
    )));
    assert!(app.interaction.last_copied_text.is_none());
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert_eq!(app.interaction.last_copied_text.as_deref(), Some(uuid));
    assert_eq!(
        clip.copies.lock().unwrap().last().map(String::as_str),
        Some(uuid)
    );
}

#[test]
fn triple_click_copies_full_wrapped_cell_and_cross_column_drag_falls_back_to_linear() {
    let uuid = "550e8400-e29b-41d4-a716-446655440000";
    let md = format!(
        "## Assistant\n\n| ID | Description |\n| --- | --- |\n| {uuid} | alpha beta gamma delta |\n"
    );
    let (mut app, _) = setup_app(false, &md);
    let mut terminal = Terminal::new(TestBackend::new(64, 24)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();

    let right_inner = app.interaction.pane_rects.right_inner.expect("right_inner");
    let scroll_y = app.interaction.last_transcript_scroll_y;
    let body_start_row = app
        .interaction
        .last_rendered_lines
        .iter()
        .position(|l| l.spans.iter().any(|s| s.content.contains("550e8400")))
        .expect("body row");

    let cell0 = app.interaction.last_rendered_meta[body_start_row]
        .table_row
        .as_deref()
        .unwrap()
        .cells[0]
        .clone();
    let cell1 = app.interaction.last_rendered_meta[body_start_row]
        .table_row
        .as_deref()
        .unwrap()
        .cells[1]
        .clone();
    let click_x = right_inner.x + cell0.content_cols.unwrap().0 as u16;
    let click_y = right_inner.y + (body_start_row - scroll_y) as u16;

    // Triple-click on the first subline of cell 0 selects & copies the entire wrapped UUID.
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        click_x,
        click_y,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        click_x,
        click_y,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        click_x,
        click_y,
    )));
    assert!(!app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        click_x,
        click_y,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        click_x,
        click_y,
    )));
    assert!(!app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        click_x,
        click_y,
    )));
    let sel = app
        .interaction
        .pane_selection
        .as_ref()
        .expect("triple-click selection");
    assert_eq!(sel.cell_cols, Some((cell0.col_start, cell0.col_end)));
    assert!(app.interaction.last_copied_text.is_none());
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert_eq!(app.interaction.last_copied_text.as_deref(), Some(uuid));

    // Dragging across `│` from cell 0 into cell 1 falls back to linear selection.
    app.interaction.last_click_info = None;
    let cross_x = right_inner.x + cell1.content_cols.unwrap().1 as u16;
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        click_x,
        click_y,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        cross_x,
        click_y,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        cross_x,
        click_y,
    )));
    let cross_sel = app
        .interaction
        .pane_selection
        .as_ref()
        .expect("cross-col selection");
    assert_eq!(cross_sel.cell_cols, None);
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    let copied_cross = app.interaction.last_copied_text.as_deref().unwrap();
    assert!(
        copied_cross.contains('│'),
        "cross-column drag must fall back to linear selection including `│`: {copied_cross:?}"
    );
}

#[test]
fn wrapped_prose_table_cell_joins_with_spaces_on_drag_and_triple_click() {
    let prose = "first second third fourth fifth sixth";
    let md = format!("## Assistant\n\n| Key | Notes |\n| --- | --- |\n| k1 | {prose} |\n");
    let (mut app, _) = setup_app(false, &md);
    let mut terminal = Terminal::new(TestBackend::new(56, 24)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();

    let right_inner = app.interaction.pane_rects.right_inner.expect("right_inner");
    let scroll_y = app.interaction.last_transcript_scroll_y;
    let body_start_row = app
        .interaction
        .last_rendered_lines
        .iter()
        .position(|l| l.spans.iter().any(|s| s.content.contains("first")))
        .expect("prose body start row");
    let mut body_end_row = body_start_row;
    while app
        .interaction
        .last_rendered_meta
        .get(body_end_row + 1)
        .and_then(|m| m.table_row.as_deref())
        .is_some_and(|tr| tr.is_continuation)
    {
        body_end_row += 1;
    }
    assert!(
        body_end_row > body_start_row,
        "prose cell must wrap across multiple sublines"
    );

    let cell1 = app.interaction.last_rendered_meta[body_start_row]
        .table_row
        .as_deref()
        .unwrap()
        .cells[1]
        .clone();
    assert_eq!(
        extract_lines_selection(
            &app.interaction.last_rendered_lines,
            &app.interaction.last_rendered_meta,
            (body_start_row, cell1.col_start),
            (body_end_row, cell1.col_end),
        ),
        prose
    );

    // Triple-click on the wrapped prose cell also copies the full space-joined sentence.
    let click_x = right_inner.x + cell1.content_cols.unwrap().0 as u16;
    let click_y = right_inner.y + (body_start_row - scroll_y) as u16;
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        click_x,
        click_y,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        click_x,
        click_y,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        click_x,
        click_y,
    )));
    assert!(!app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        click_x,
        click_y,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        click_x,
        click_y,
    )));
    assert!(!app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        click_x,
        click_y,
    )));
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert_eq!(app.interaction.last_copied_text.as_deref(), Some(prose));
}

#[test]
fn double_click_transcript_inline_code_wrapped_uuid_and_shell_pty_tokens() {
    // 1. Wrapped table cell bare UUID & inline-code command in Transcript both double-click cleanly
    let uuid = "0cfa15b3-dd1b-43b4-9b65-51304eac62e2";
    let cmd = "git checkout feature/triage-1p3b";
    let md = format!(
        "## Assistant\n\n| Session | Cmd |\n| --- | --- |\n| {uuid} | `{cmd}` |\n\n```sh\ncargo test --workspace\n```\n"
    );
    let (mut app, _) = setup_app(false, &md);
    let mut terminal = Terminal::new(TestBackend::new(62, 24)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();

    let right_inner = app.interaction.pane_rects.right_inner.expect("right_inner");
    let scroll_y = app.interaction.last_transcript_scroll_y;
    let body_row = app
        .interaction
        .last_rendered_lines
        .iter()
        .position(|l| l.spans.iter().any(|s| s.content.contains("0cfa15b3")))
        .expect("uuid row");
    let cell0 = app.interaction.last_rendered_meta[body_row]
        .table_row
        .as_deref()
        .unwrap()
        .cells[0]
        .clone();
    let click_uuid_x = right_inner.x + cell0.content_cols.unwrap().0 as u16;
    let click_uuid_y = right_inner.y + (body_row - scroll_y) as u16;

    // Double-click bare wrapped UUID -> selects full UUID across cell wraps!
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        app.handle_mouse_event(mouse(kind, click_uuid_x, click_uuid_y));
    }
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert_eq!(app.interaction.last_copied_text.as_deref(), Some(uuid));

    // Double-click wrapped inline code inside table cell 1 -> selects entire `git checkout feature/triage-1p3b`!
    app.interaction.last_click_info = None;
    let cell1 = app.interaction.last_rendered_meta[body_row]
        .table_row
        .as_deref()
        .unwrap()
        .cells[1]
        .clone();
    let click_cmd_x = right_inner.x + cell1.content_cols.unwrap().0 as u16;
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        app.handle_mouse_event(mouse(kind, click_cmd_x, click_uuid_y));
    }
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert_eq!(app.interaction.last_copied_text.as_deref(), Some(cmd));

    // Double-click inside fenced block (`--workspace`) -> selects single token `--workspace`
    app.interaction.last_click_info = None;
    let fence_row = app
        .interaction
        .last_rendered_lines
        .iter()
        .position(|l| l.spans.iter().any(|s| s.content.contains("--workspace")))
        .expect("fence row");
    let fence_text: String = app.interaction.last_rendered_lines[fence_row]
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    let ws_col = fence_text.find("--workspace").unwrap();
    let fence_x = right_inner.x + ws_col as u16;
    let fence_y = right_inner.y + (fence_row - scroll_y) as u16;
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        app.handle_mouse_event(mouse(kind, fence_x, fence_y));
    }
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert_eq!(
        app.interaction.last_copied_text.as_deref(),
        Some("--workspace")
    );

    // 2. Embedded Shell PTY double-click selects full branch/path token
    let pty_text = "branch feature/triage-1p3b-xpu-train";
    let row_cells: Vec<grein_tui::engine_port::PtyCell> = pty_text
        .chars()
        .map(|ch| grein_tui::engine_port::PtyCell {
            contents: ch.to_string(),
            ..Default::default()
        })
        .collect();
    assert_eq!(
        grein_tui::selection::word_bounds_at(pty_text, 10),
        Some((7, 35))
    );
    assert_eq!(row_cells.len(), pty_text.len());
}
