use std::sync::{Arc, Mutex};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::ThreadKind;
use grein_tui::app::{App, AppAction, FocusedPane, SidebarView, ThreadItem};
use grein_tui::engine_port::{
    PtyCell, PtyMouseEncoding, PtyMouseMode, PtyScreenSnapshot, ThreadMeta, WorktreeEntry,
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
    app.worktree_panel.worktrees = vec![
        WorktreeEntry {
            repo_root: "/repo".to_string(),
            repo_name: "grein".to_string(),
            path: "/repo".to_string(),
            branch: Some("main".to_string()),
            head_short: Some("abc".to_string()),
            is_primary: true,
            is_detached: false,
            is_grein_managed: false,
            dirty_count: 1,
            added_lines: 1,
            deleted_lines: 0,
            attached_thread_ids: vec!["a1".to_string()],
        },
        WorktreeEntry {
            repo_root: "/repo".to_string(),
            repo_name: "grein".to_string(),
            path: "/repo-wt2".to_string(),
            branch: Some("wt2".to_string()),
            head_short: Some("def".to_string()),
            is_primary: false,
            is_detached: false,
            is_grein_managed: true,
            dirty_count: 0,
            added_lines: 0,
            deleted_lines: 0,
            attached_thread_ids: vec![],
        },
    ];
    app.sync_anchors();
    app.select_active_thread_in_tree();
    app.set_focus(FocusedPane::Composer);
    (app, clip)
}

fn find_rendered_row(app: &App, needle: &str) -> usize {
    app.interaction
        .last_rendered_lines
        .iter()
        .position(|l| l.spans.iter().any(|s| s.content.contains(needle)))
        .unwrap_or_else(|| panic!("missing rendered line containing {needle:?}"))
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
fn selection_gestures_mark_without_auto_copy_flash_or_toast_across_llm_diff_and_shell() {
    let (mut app, clip) = build_app();
    let mut term = Terminal::new(TestBackend::new(90, 24)).unwrap();
    draw(&mut term, &mut app);

    let right_inner = app.interaction.pane_rects.right_inner.unwrap();
    let (alpha_x, vis_y) = find_text_in_rect(&term, right_inner, "alpha_token");

    // 1. LLM Transcript: drag, double-click, triple-click -> zero copy/flash/toast
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        alpha_x,
        vis_y,
        KeyModifiers::NONE
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        alpha_x + 4,
        vis_y,
        KeyModifiers::NONE
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        alpha_x + 4,
        vis_y,
        KeyModifiers::NONE
    )));
    assert!(clip.copies().is_empty());
    assert!(app.interaction.last_copied_text.is_none());
    assert!(app.dopamine.copy_flash.is_none());
    assert!(app.interaction.status_notice.is_none());
    assert_eq!(
        app.interaction
            .pane_selection
            .as_ref()
            .and_then(|s| s.selected_text.as_deref()),
        Some("alpha")
    );

    // Double-click and triple-click
    app.interaction.last_click_info = None;
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
        MouseEventKind::Down(MouseButton::Left),
    ] {
        app.handle_mouse_event(mouse(kind, alpha_x + 1, vis_y, KeyModifiers::NONE));
    }
    assert!(clip.copies().is_empty());
    assert!(app.dopamine.copy_flash.is_none());
    assert!(app.interaction.status_notice.is_none());
    assert_eq!(
        app.interaction
            .pane_selection
            .as_ref()
            .and_then(|s| s.selected_text.as_deref()),
        Some("alpha_token")
    );
    app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        alpha_x + 1,
        vis_y,
        KeyModifiers::NONE,
    ));
    assert!(clip.copies().is_empty());
    assert!(app.dopamine.copy_flash.is_none());
    assert!(app.interaction.status_notice.is_none());
    assert_eq!(
        app.interaction
            .pane_selection
            .as_ref()
            .and_then(|s| s.selected_text.as_deref()),
        Some("✦ alpha_token beta_token gamma")
    );

    // 2. WorktreeDiff: drag, double-click, triple-click -> zero copy/flash/toast
    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    app.set_focus(FocusedPane::Tree);
    app.worktree_panel.worktree_selected_idx = 1;
    app.worktree_panel.worktree_diff_preview = "+let explicit_diff = true;\n".to_string();
    draw(&mut term, &mut app);
    let right_inner = app.interaction.pane_rects.right_inner.unwrap();
    let diff_row = find_rendered_row(&app, "explicit_diff");
    let diff_y = right_inner.y + (diff_row - app.worktree_panel.worktree_diff_scroll) as u16;
    app.interaction.last_click_info = None;
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        right_inner.x,
        diff_y,
        KeyModifiers::NONE
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        right_inner.x + 4,
        diff_y,
        KeyModifiers::NONE
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        right_inner.x + 4,
        diff_y,
        KeyModifiers::NONE
    )));
    assert!(clip.copies().is_empty());
    assert!(app.dopamine.copy_flash.is_none());
    assert!(app.interaction.status_notice.is_none());
    assert_eq!(
        app.interaction
            .pane_selection
            .as_ref()
            .and_then(|s| s.selected_text.as_deref()),
        Some("+let ")
    );
    assert_eq!(
        app.interaction
            .pane_selection
            .as_ref()
            .and_then(|s| s.thread_id.as_ref()),
        None
    );

    // 3. Shell PTY: drag, double-click, triple-click -> zero copy/flash/toast
    app.worktree_panel.sidebar_view = SidebarView::Grein;
    app.switch_thread("s1");
    draw(&mut term, &mut app);
    let right_inner = app.interaction.pane_rects.right_inner.unwrap();
    app.thread_store.pty_screens.insert(
        "s1".to_string(),
        make_pty_snapshot(
            &["cargo test --locked"],
            right_inner.height,
            right_inner.width,
            PtyMouseMode::None,
        ),
    );
    draw(&mut term, &mut app);
    app.interaction.last_click_info = None;
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
        MouseEventKind::Down(MouseButton::Left),
    ] {
        app.handle_mouse_event(mouse(
            kind,
            right_inner.x + 6,
            right_inner.y,
            KeyModifiers::NONE,
        ));
    }
    assert!(clip.copies().is_empty());
    assert!(app.dopamine.copy_flash.is_none());
    assert!(app.interaction.status_notice.is_none());
    assert_eq!(
        app.interaction
            .pane_selection
            .as_ref()
            .and_then(|s| s.selected_text.as_deref()),
        Some("test")
    );
    app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        right_inner.x + 6,
        right_inner.y,
        KeyModifiers::NONE,
    ));
    assert!(clip.copies().is_empty());
    assert!(app.dopamine.copy_flash.is_none());
    assert!(app.interaction.status_notice.is_none());
    assert_eq!(
        app.interaction
            .pane_selection
            .as_ref()
            .and_then(|s| s.selected_text.as_deref()),
        Some("cargo test --locked")
    );
}

#[test]
fn explicit_copy_shortcuts_and_unselected_fallbacks_work_across_all_modes() {
    let (mut app, clip) = build_app();
    let mut term = Terminal::new(TestBackend::new(90, 24)).unwrap();
    draw(&mut term, &mut app);

    let right_inner = app.interaction.pane_rects.right_inner.unwrap();
    let (alpha_x, vis_y) = find_text_in_rect(&term, right_inner, "alpha_token");

    let mark_transcript_word = |app: &mut App| {
        app.interaction.last_click_info = None;
        app.handle_mouse_event(mouse(
            MouseEventKind::Down(MouseButton::Left),
            alpha_x + 1,
            vis_y,
            KeyModifiers::NONE,
        ));
        app.handle_mouse_event(mouse(
            MouseEventKind::Up(MouseButton::Left),
            alpha_x + 1,
            vis_y,
            KeyModifiers::NONE,
        ));
        app.handle_mouse_event(mouse(
            MouseEventKind::Down(MouseButton::Left),
            alpha_x + 1,
            vis_y,
            KeyModifiers::NONE,
        ));
        assert!(app.has_copyable_selection());
    };

    // 1. Ctrl+Shift+C copies when selected, and is a safe no-op when unselected
    mark_transcript_word(&mut app);
    assert!(app.handle_key_event(key(
        KeyCode::Char('C'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT
    )));
    assert_eq!(clip.copies(), vec!["alpha_token".to_string()]);
    assert!(!app.has_copyable_selection());
    assert!(app.handle_key_event(key(
        KeyCode::Char('c'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT
    )));
    assert_eq!(clip.copies().len(), 1);

    // 2. Cmd+C (Super+C) copies when selected, no-op when unselected, ignored behind modal
    mark_transcript_word(&mut app);
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::SUPER)));
    assert_eq!(clip.copies().len(), 2);
    assert!(!app.has_copyable_selection());
    assert!(!app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::SUPER)));
    assert_eq!(clip.copies().len(), 2);
    mark_transcript_word(&mut app);
    app.open_command_palette("");
    assert!(!app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::SUPER)));
    if app.is_palette_active() {
        app.modals.active = None;
    }
    app.clear_pane_selection();

    // 3. Ctrl+C in Agent Composer: selected copies (even with draft or busy turn); unselected clears draft / cancels
    app.composer.input_buffer = "keep my draft".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();
    app.thread_store
        .thread_statuses
        .insert("a1".to_string(), "streaming".to_string());
    mark_transcript_word(&mut app);
    app.pending_actions.clear();
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert_eq!(clip.copies().len(), 3);
    assert_eq!(app.composer.input_buffer, "keep my draft");
    assert!(app.pending_actions.is_empty());

    // Unselected Ctrl+C with busy turn cancels turn
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::CancelTurn { ref thread_id }) if thread_id == "a1"
    ));

    // Unselected Ctrl+C when idle clears draft
    app.thread_store.thread_statuses.clear();
    app.thread_store.cancelling_threads.clear();
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert!(app.composer.input_buffer.is_empty());

    // 4. Right-click copies when selected; no-op when unselected
    mark_transcript_word(&mut app);
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Right),
        right_inner.x + 2,
        vis_y,
        KeyModifiers::NONE,
    )));
    assert_eq!(clip.copies().len(), 4);
    assert!(!app.has_copyable_selection());
    assert!(!app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Right),
        right_inner.x + 2,
        vis_y,
        KeyModifiers::NONE,
    )));

    // 5. Shell PTY: Ctrl+C with selection copies (never sends \x03); Ctrl+Shift+C unselected never sends \x03; Ctrl+C unselected sends \x03; right-click unselected forwards SGR
    app.switch_thread("s1");
    draw(&mut term, &mut app);
    let term_inner = app.interaction.pane_rects.right_inner.unwrap();
    app.thread_store.pty_screens.insert(
        "s1".to_string(),
        make_pty_snapshot(
            &["echo shell_ok"],
            term_inner.height,
            term_inner.width,
            PtyMouseMode::PressRelease,
        ),
    );
    draw(&mut term, &mut app);
    app.pending_actions.clear();

    // Alt+Drag marks text in PTY even with mouse protocol enabled
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        term_inner.x + 5,
        term_inner.y,
        KeyModifiers::ALT,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        term_inner.x + 12,
        term_inner.y,
        KeyModifiers::NONE,
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        term_inner.x + 12,
        term_inner.y,
        KeyModifiers::NONE,
    )));
    assert!(app.has_copyable_selection());
    assert!(app.pending_actions.is_empty());

    // Live shell Ctrl+C ALWAYS sends SIGINT (0x03) without stealing or clearing selection;
    // Ctrl+Shift+C copies active selection.
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::PtyWrite {
            thread_id: "s1".to_string(),
            bytes: vec![0x03],
        })
    );
    assert!(app.has_copyable_selection());

    assert!(app.handle_key_event(key(
        KeyCode::Char('C'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT
    )));
    assert_eq!(clip.copies().last().map(String::as_str), Some("shell_ok"));
    assert!(app.pending_actions.is_empty());

    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::PtyWrite {
            thread_id: "s1".to_string(),
            bytes: vec![0x03],
        })
    );

    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Right),
        term_inner.x + 1,
        term_inner.y,
        KeyModifiers::NONE,
    )));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::PtyWrite {
            thread_id: "s1".to_string(),
            bytes: b"\x1b[<2;2;1M".to_vec(),
        })
    );

    // 6. MANAGE Grein: Ctrl+C with selection copies instead of quitting; Ctrl+Shift+C unselected does NOT quit; Ctrl+C unselected quits
    app.switch_thread("a1");
    app.set_focus(FocusedPane::Tree);
    draw(&mut term, &mut app);
    let right_inner = app.interaction.pane_rects.right_inner.unwrap();
    let (alpha_x, vis_y) = find_text_in_rect(&term, right_inner, "alpha_token");
    app.interaction.last_click_info = None;
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
        MouseEventKind::Down(MouseButton::Left),
    ] {
        app.handle_mouse_event(mouse(kind, alpha_x + 1, vis_y, KeyModifiers::NONE));
    }
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert_eq!(
        clip.copies().last().map(String::as_str),
        Some("alpha_token")
    );
    assert!(!app.should_quit());
    assert!(app.modals.quit_confirm().is_none());
    assert!(!app.has_copyable_selection());
    assert!(app.handle_key_event(key(
        KeyCode::Char('C'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT
    )));
    assert!(!app.should_quit());
    assert!(app.modals.quit_confirm().is_none());
    if let Some(snap) = app.thread_store.pty_screens.get_mut("s1") {
        snap.exited = true;
    }
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert!(app.should_quit());
}

#[test]
fn esc_tree_navigation_and_thread_id_guard_clear_and_isolate_selections() {
    let (mut app, _) = build_app();
    let mut term = Terminal::new(TestBackend::new(90, 24)).unwrap();
    draw(&mut term, &mut app);

    let mark_right_line = |app: &mut App, x: u16, y: u16| {
        app.interaction.last_click_info = None;
        for kind in [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
            MouseEventKind::Down(MouseButton::Left),
        ] {
            app.handle_mouse_event(mouse(kind, x, y, KeyModifiers::NONE));
        }
        assert!(app.has_copyable_selection());
    };

    let right_inner = app.interaction.pane_rects.right_inner.unwrap();
    let row = find_rendered_row(&app, "alpha_token");
    let vis_y = right_inner.y + (row - app.interaction.last_transcript_scroll_y) as u16;

    // 1. Esc in idle Agent Composer clears selection and stays in Composer
    mark_right_line(&mut app, right_inner.x + 1, vis_y);
    assert!(app.handle_key_event(key(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(app.interaction.pane_selection.is_none());
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // 2. Esc in MANAGE Grein clears selection first before activating selected node
    app.set_focus(FocusedPane::Tree);
    mark_right_line(&mut app, right_inner.x + 1, vis_y);
    assert!(app.handle_key_event(key(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(app.interaction.pane_selection.is_none());
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    assert!(app.handle_key_event(key(KeyCode::Esc, KeyModifiers::NONE)));
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // 3. Thread-id guard + tree cursor move clears selection
    app.set_focus(FocusedPane::Tree);
    mark_right_line(&mut app, right_inner.x + 1, vis_y);
    assert_eq!(
        app.interaction
            .pane_selection
            .as_ref()
            .and_then(|s| s.thread_id.as_deref()),
        Some("a1")
    );
    // Even if selection survived manually while previewing a2, render guard suppresses bleed
    app.thread_store.tree.select_index(1);
    draw(&mut term, &mut app);
    let sel_bg = app.ui_prefs.theme_palette.selection_bg;
    let buf = term.backend().buffer();
    for x in right_inner.left()..right_inner.right() {
        assert_ne!(
            buf[(x, vis_y)].bg,
            sel_bg,
            "a1 selection must not bleed onto a2 preview"
        );
    }
    // Pressing j in tree clears selection cleanly
    app.thread_store.tree.select_index(0);
    mark_right_line(&mut app, right_inner.x + 1, vis_y);
    assert!(app.handle_key_event(key(KeyCode::Char('j'), KeyModifiers::NONE)));
    assert!(app.interaction.pane_selection.is_none());

    // 4. Esc in MANAGE Worktrees clears Diff selection first, and j/k in Worktrees clears Diff selection
    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    app.set_focus(FocusedPane::Tree);
    app.worktree_panel.worktree_selected_idx = 1;
    app.worktree_panel.worktree_diff_preview = "+diff_line_one\n".to_string();
    draw(&mut term, &mut app);
    let wt_inner = app.interaction.pane_rects.right_inner.unwrap();
    let diff_row = find_rendered_row(&app, "+diff_line_one");
    let diff_y = wt_inner.y + (diff_row - app.worktree_panel.worktree_diff_scroll) as u16;
    mark_right_line(&mut app, wt_inner.x + 1, diff_y);
    assert!(app.handle_key_event(key(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(app.interaction.pane_selection.is_none());
    assert_eq!(app.focused_pane(), FocusedPane::Tree);

    mark_right_line(&mut app, wt_inner.x + 1, diff_y);
    assert!(app.handle_key_event(key(KeyCode::Char('j'), KeyModifiers::NONE)));
    assert!(app.interaction.pane_selection.is_none());

    // 5. Esc in live and exited Terminal clears selection first before PTY write / focus_tree
    app.worktree_panel.sidebar_view = SidebarView::Grein;
    app.switch_thread("s1");
    draw(&mut term, &mut app);
    let term_inner = app.interaction.pane_rects.right_inner.unwrap();
    app.thread_store.pty_screens.insert(
        "s1".to_string(),
        make_pty_snapshot(
            &["hello_term"],
            term_inner.height,
            term_inner.width,
            PtyMouseMode::None,
        ),
    );
    draw(&mut term, &mut app);
    app.pending_actions.clear();
    mark_right_line(&mut app, term_inner.x + 1, term_inner.y);
    assert!(app.handle_key_event(key(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(app.interaction.pane_selection.is_none());
    assert!(app.pending_actions.is_empty());
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);

    if let Some(snap) = app.thread_store.pty_screens.get_mut("s1") {
        snap.exited = true;
        snap.exit_code = Some(0);
    }
    mark_right_line(&mut app, term_inner.x + 1, term_inner.y);
    assert!(app.handle_key_event(key(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(app.interaction.pane_selection.is_none());
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);
    assert!(app.handle_key_event(key(KeyCode::Esc, KeyModifiers::NONE)));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);

    // 6. Legacy FocusedPane::Transcript Esc clears selection first
    app.switch_thread("a1");
    app.set_focus(FocusedPane::Transcript);
    draw(&mut term, &mut app);
    let right_inner = app.interaction.pane_rects.right_inner.unwrap();
    let row = find_rendered_row(&app, "alpha_token");
    let vis_y = right_inner.y + (row - app.interaction.last_transcript_scroll_y) as u16;
    mark_right_line(&mut app, right_inner.x + 1, vis_y);
    assert!(app.handle_key_event(key(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(app.interaction.pane_selection.is_none());
    assert_eq!(app.focused_pane(), FocusedPane::Transcript);
}

#[test]
fn unfocused_split_drag_defers_focus_and_targeted_flash_highlights_copied_slot_only() {
    let (mut app, clip) = build_app();
    app.execute_sidebar_command(":pin a2 2");
    app.request_activate_thread("a1", true);

    let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
    draw(&mut term, &mut app);

    let a1_hit = app.split.hit_for_slot(SlotId::Slot1).unwrap().clone();
    let a2_hit = app.split.hit_for_slot(SlotId::Slot2).unwrap().clone();
    assert_eq!(a1_hit.thread_id.as_deref(), Some("a1"));
    assert_eq!(a2_hit.thread_id.as_deref(), Some("a2"));
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
    assert!(a1_hit.composer_inner.is_some());
    assert!(a2_hit.composer_inner.is_none());

    let a2_inner = a2_hit.content_inner.unwrap();
    let (word_x, word_y) = find_text_in_rect(&term, a2_inner, "beta_pane_word");

    // 1. Drag across unfocused pane a2 -> never steals focus or shifts Composer!
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        word_x,
        word_y,
        KeyModifiers::NONE
    )));
    assert_eq!(app.active_thread_id(), "a1");
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        word_x + 13,
        word_y,
        KeyModifiers::NONE
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        word_x + 13,
        word_y,
        KeyModifiers::NONE
    )));
    assert_eq!(app.active_thread_id(), "a1");
    assert_eq!(app.split.focused_pane, SlotId::Slot1);
    assert_eq!(app.split.selection_slot, Some(SlotId::Slot2));
    assert_eq!(
        app.interaction
            .pane_selection
            .as_ref()
            .and_then(|s| s.selected_text.as_deref()),
        Some("beta_pane_word")
    );
    assert!(clip.copies().is_empty());

    // Re-draw and verify Composer is STILL in Slot1 (a1), not Slot2 (a2)
    draw(&mut term, &mut app);
    assert!(app
        .split
        .hit_for_slot(SlotId::Slot1)
        .unwrap()
        .composer_inner
        .is_some());
    assert!(app
        .split
        .hit_for_slot(SlotId::Slot2)
        .unwrap()
        .composer_inner
        .is_none());

    // 2. Plain Ctrl+C does NOT steal unfocused a2's selection; Ctrl+Shift+C copies a2's selection, clears it, and flashes ONLY Slot2's border!
    assert!(app.handle_key_event(key(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    assert!(
        clip.copies().is_empty(),
        "plain Ctrl+C must not copy unfocused split pane"
    );
    assert!(app.interaction.pane_selection.is_some());
    assert!(app.handle_key_event(key(
        KeyCode::Char('C'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT
    )));
    assert_eq!(clip.copies(), vec!["beta_pane_word".to_string()]);
    assert!(app.interaction.pane_selection.is_none());
    assert_eq!(app.split.selection_slot, None);
    let flash = app
        .dopamine
        .copy_flash
        .as_ref()
        .expect("targeted copy_flash");
    assert_eq!(flash.slot_id, Some(SlotId::Slot2));
    assert!(flash.border_only);

    draw(&mut term, &mut app);
    let buf = term.backend().buffer();
    assert_eq!(
        buf[(a2_hit.outer_rect.x, a2_hit.outer_rect.y)].fg,
        app.ui_prefs.theme_palette.success
    );
    assert_ne!(
        buf[(a1_hit.outer_rect.x, a1_hit.outer_rect.y)].fg,
        app.ui_prefs.theme_palette.success
    );

    // 3. Edge-clamp drag: starting on rightmost column and dragging further right still marks drag_moved=true (does not focus a2)
    app.clear_copy_flash();
    let right_edge_x = a2_inner.right() - 1;
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        right_edge_x,
        word_y,
        KeyModifiers::NONE
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Drag(MouseButton::Left),
        right_edge_x + 4,
        word_y,
        KeyModifiers::NONE
    )));
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        right_edge_x + 4,
        word_y,
        KeyModifiers::NONE
    )));
    assert_eq!(app.active_thread_id(), "a1");
    assert_eq!(app.split.focused_pane, SlotId::Slot1);

    // 4. Clean single-click (Down -> Up at same pos) focuses a2 on Up and preserves click chain for double-click
    app.clear_pane_selection();
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        word_x,
        word_y,
        KeyModifiers::NONE
    )));
    assert_eq!(app.active_thread_id(), "a1", "Down must not focus yet");
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Up(MouseButton::Left),
        word_x,
        word_y,
        KeyModifiers::NONE
    )));
    assert_eq!(app.active_thread_id(), "a2", "clean click Up focuses a2");
    assert_eq!(app.split.focused_pane, SlotId::Slot2);
    assert!(app.handle_mouse_event(mouse(
        MouseEventKind::Down(MouseButton::Left),
        word_x,
        word_y,
        KeyModifiers::NONE
    )));
    assert_eq!(
        app.interaction
            .pane_selection
            .as_ref()
            .and_then(|s| s.selected_text.as_deref()),
        Some("beta_pane_word")
    );
}
