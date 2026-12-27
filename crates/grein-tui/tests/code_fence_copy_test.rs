use std::sync::{Arc, Mutex};

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::ThreadKind;
use grein_tui::app::{ActiveModal, App, FocusedPane, SideQuestionExchange, TuiServices};
use grein_tui::clipboard::ClipboardPort;
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, HydratedTurn, SideQuestionContextMode, ThreadMeta,
    TuiEngineEvent,
};
use grein_tui::markdown::{
    default_ansi_renderer, default_markdown_parser, wrap_tagged_lines_with_meta, CodeCopyTarget,
    LineMeta, WrappableLine,
};
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, draw_frame_mut};
use grein_tui::selection::{extract_lines_selection, resolve_double_click_selection};
use grein_tui::syntax::default_highlighter;
use grein_tui::theme::{ThemePalette, ThemePreset};
use ratatui::backend::TestBackend;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::Terminal;

#[derive(Default)]
struct RecordingClipboard {
    copies: Mutex<Vec<String>>,
}

impl RecordingClipboard {
    fn copies(&self) -> Vec<String> {
        self.copies.lock().expect("copies lock").clone()
    }
}

impl ClipboardPort for RecordingClipboard {
    fn copy(&self, text: &str) -> Result<String, String> {
        self.copies
            .lock()
            .expect("copies lock")
            .push(text.to_string());
        Ok("test".to_string())
    }

    fn read_clipboard(&self) -> Result<String, String> {
        Ok(self
            .copies
            .lock()
            .expect("copies lock")
            .last()
            .cloned()
            .unwrap_or_default())
    }

    fn read_primary(&self) -> Result<String, String> {
        Ok(String::new())
    }
}

fn mouse_ev(kind: MouseEventKind, column: u16, row: u16, modifiers: KeyModifiers) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers,
    }
}

fn click(app: &mut App, column: u16, row: u16, modifiers: KeyModifiers) {
    assert!(app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers,
    )));
    let _ = app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        column,
        row,
        modifiers,
    ));
}

fn setup_two_agent_app(a2_prompt_on_enter: bool) -> (App, Arc<RecordingClipboard>) {
    let clip = Arc::new(RecordingClipboard::default());
    let services =
        TuiServices::default().with_clipboard(Arc::clone(&clip) as Arc<dyn ClipboardPort>);
    let mut app = App::with_services(services);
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
                    turns: vec![HydratedTurn {
                        id: "t-1".to_string(),
                        role: "Assistant".to_string(),
                        content: "Primary pane content".to_string(),
                    }],
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a2".to_string(),
                    title: "Agent Two".to_string(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    turns: vec![HydratedTurn {
                        id: "t-2".to_string(),
                        role: "Assistant".to_string(),
                        content: "Secondary pane content".to_string(),
                    }],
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
                    profile_id: a2_prompt_on_enter.then(|| "isolated".to_string()),
                    profile_prompt_on_enter: a2_prompt_on_enter,
                    ..ThreadMeta::default()
                },
            ],
        },
    );
    app.set_focus(FocusedPane::Composer);
    app.pending_actions.clear();
    (app, clip)
}

fn build_code_fence_fixture() -> (Vec<Line<'static>>, Vec<LineMeta>, &'static str) {
    let payload = "let x = 1;\n\nlet y = 2;";
    let mut header =
        WrappableLine::plain(Line::from(vec![Span::raw("╭─ rust ─"), Span::raw(" ⧉")]));
    header.is_fence_chrome = true;
    header.code_copy = Some(CodeCopyTarget {
        start_col: 9,
        end_col: 11,
        text: Arc::from(payload),
    });

    let mut body1 = WrappableLine::plain(Line::raw("│ let x = 1;"));
    body1.gutter_prefix_cols = 2;

    let mut blank = WrappableLine::plain(Line::raw("│ "));
    blank.gutter_prefix_cols = 2;

    let mut body2 = WrappableLine::plain(Line::raw("│ let y = 2;"));
    body2.gutter_prefix_cols = 2;

    let mut footer = WrappableLine::plain(Line::raw("╰───"));
    footer.is_fence_chrome = true;

    let (lines, meta) = wrap_tagged_lines_with_meta(vec![header, body1, blank, body2, footer], 80);
    (lines, meta, payload)
}

#[test]
fn line_meta_code_copy_at_enforces_half_open_column_bounds() {
    let meta = LineMeta {
        is_fence_chrome: true,
        code_copy: Some(CodeCopyTarget {
            start_col: 9,
            end_col: 11,
            text: Arc::from("fn main() {}"),
        }),
        ..LineMeta::default()
    };

    assert_eq!(meta.code_copy_at(8), None);
    assert_eq!(meta.code_copy_at(9), Some("fn main() {}"));
    assert_eq!(meta.code_copy_at(10), Some("fn main() {}"));
    assert_eq!(meta.code_copy_at(11), None);
}

#[test]
fn extract_lines_selection_skips_fence_chrome_preserves_inner_blanks_and_strips_gutters() {
    let (lines, meta, payload) = build_code_fence_fixture();

    assert_eq!(
        extract_lines_selection(&lines, &meta, (0, 0), (4, 3)),
        payload
    );
    assert_eq!(
        extract_lines_selection(&lines, &meta, (1, 0), (4, 3)),
        payload
    );
    assert_eq!(
        extract_lines_selection(&lines, &meta, (0, 0), (3, 20)),
        payload
    );
    assert_eq!(extract_lines_selection(&lines, &meta, (0, 0), (0, 10)), "");
    assert_eq!(extract_lines_selection(&lines, &meta, (4, 0), (4, 3)), "");
    assert_eq!(extract_lines_selection(&lines, &meta, (1, 0), (1, 1)), "");
    assert_eq!(
        extract_lines_selection(&lines, &meta, (1, 0), (2, 1)),
        "let x = 1;"
    );
    assert_eq!(
        extract_lines_selection(&lines, &meta, (1, 0), (3, 1)),
        "let x = 1;\n"
    );
    assert_eq!(
        extract_lines_selection(&lines, &meta, (1, 2), (3, 2)),
        "let x = 1;\n\nl"
    );
}

#[test]
fn extract_lines_selection_strips_gutter_across_wrapped_blockquote_lines() {
    let lines = vec![Line::raw("│ alpha beta"), Line::raw("│ gamma")];
    let meta = vec![
        LineMeta {
            gutter_prefix_cols: 2,
            ..LineMeta::default()
        },
        LineMeta {
            soft_wrapped: true,
            joined_by_space: true,
            gutter_prefix_cols: 2,
            ..LineMeta::default()
        },
    ];

    assert_eq!(
        extract_lines_selection(&lines, &meta, (0, 0), (1, 20)),
        "alpha beta gamma"
    );
    assert_eq!(
        extract_lines_selection(&lines, &meta, (0, 2), (0, 6)),
        "alpha"
    );
}

#[test]
fn double_click_ignores_fence_chrome_and_gutter_prefix() {
    let (lines, meta, _) = build_code_fence_fixture();

    assert_eq!(resolve_double_click_selection(&lines, &meta, 0, 3), None);
    assert_eq!(resolve_double_click_selection(&lines, &meta, 0, 10), None);
    assert_eq!(resolve_double_click_selection(&lines, &meta, 4, 1), None);
    assert_eq!(resolve_double_click_selection(&lines, &meta, 1, 0), None);
    assert_eq!(resolve_double_click_selection(&lines, &meta, 1, 1), None);
    assert_eq!(
        resolve_double_click_selection(&lines, &meta, 1, 3),
        Some(((1, 2), (1, 4), None))
    );
}

#[test]
fn single_pane_code_copy_click_drag_double_triple_and_modifier_guards() {
    let (mut app, clip) = setup_two_agent_app(false);
    let mut terminal = Terminal::new(TestBackend::new(110, 26)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();

    let right_inner = app.interaction.pane_rects.right_inner.expect("right_inner");
    let (lines, meta, payload) = build_code_fence_fixture();
    app.interaction.last_rendered_lines = Arc::new(lines);
    app.interaction.last_rendered_meta = Arc::new(meta);
    app.interaction.last_transcript_scroll_y = 0;

    let chrome_y = right_inner.y;
    let icon_start_x = right_inner.x + 9;
    let icon_end_x = right_inner.x + 11;

    click(&mut app, icon_start_x - 1, chrome_y, KeyModifiers::NONE);
    app.interaction.last_click_info = None;
    click(&mut app, icon_end_x, chrome_y, KeyModifiers::NONE);
    app.interaction.last_click_info = None;
    click(&mut app, icon_start_x, chrome_y, KeyModifiers::SHIFT);
    app.interaction.last_click_info = None;
    assert!(clip.copies().is_empty());

    assert!(app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        icon_start_x,
        chrome_y,
        KeyModifiers::NONE,
    )));
    assert!(app.handle_mouse_event(mouse_ev(
        MouseEventKind::Drag(MouseButton::Left),
        icon_start_x + 1,
        chrome_y,
        KeyModifiers::NONE,
    )));
    assert!(app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        icon_start_x,
        chrome_y,
        KeyModifiers::NONE,
    )));
    assert!(clip.copies().is_empty());
    app.clear_pane_selection();

    click(&mut app, icon_start_x, chrome_y, KeyModifiers::NONE);
    assert_eq!(clip.copies(), vec![payload.to_string()]);
    assert_eq!(app.interaction.last_copied_text.as_deref(), Some(payload));
    assert!(app.dopamine.copy_flash.is_some());

    // Immediate second click at the same cell is a double-click and must not re-copy or select chrome.
    click(&mut app, icon_start_x, chrome_y, KeyModifiers::NONE);
    assert_eq!(clip.copies().len(), 1);
    assert!(app.interaction.pane_selection.is_none());

    app.interaction.last_click_info = None;
    app.clear_copy_flash();
    click(&mut app, icon_start_x + 1, chrome_y, KeyModifiers::NONE);
    assert_eq!(clip.copies().len(), 2);

    // Drag across entire code fence skips chrome, strips gutters, and keeps inner blank line.
    app.interaction.last_click_info = None;
    assert!(app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        right_inner.x,
        chrome_y,
        KeyModifiers::NONE,
    )));
    assert!(app.handle_mouse_event(mouse_ev(
        MouseEventKind::Drag(MouseButton::Left),
        right_inner.x + 3,
        chrome_y + 4,
        KeyModifiers::NONE,
    )));
    assert!(app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        right_inner.x + 3,
        chrome_y + 4,
        KeyModifiers::NONE,
    )));
    assert_eq!(
        app.interaction
            .pane_selection
            .as_ref()
            .and_then(|s| s.selected_text.as_deref()),
        Some(payload)
    );

    // Triple-click on guttered body line strips `"│ "`; triple-click on chrome yields no selection.
    app.clear_pane_selection();
    for _ in 0..3 {
        click(
            &mut app,
            right_inner.x + 3,
            chrome_y + 1,
            KeyModifiers::NONE,
        );
    }
    assert_eq!(
        app.interaction
            .pane_selection
            .as_ref()
            .and_then(|s| s.selected_text.as_deref()),
        Some("let x = 1;")
    );

    app.clear_pane_selection();
    for _ in 0..3 {
        click(&mut app, right_inner.x + 2, chrome_y, KeyModifiers::NONE);
    }
    assert!(app.interaction.pane_selection.is_none());
}

#[test]
fn split_pane_code_copy_click_targets_slot_and_respects_profile_confirm_guard() {
    let (mut app, clip) = setup_two_agent_app(false);
    app.execute_sidebar_command(":pin a2 1");
    let mut terminal = Terminal::new(TestBackend::new(120, 28)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();

    let (lines, meta, payload) = build_code_fence_fixture();
    let pinned_idx = app
        .split
        .rendered_panes
        .iter()
        .position(|h| h.thread_id.as_deref() == Some("a2"))
        .expect("pinned pane hit");
    let pinned_hit = &mut app.split.rendered_panes[pinned_idx];
    let inner = pinned_hit.content_inner.expect("pinned content_inner");
    let expected_slot = pinned_hit.slot_id;
    pinned_hit.scroll_y = 0;
    pinned_hit.rendered_lines = Arc::new(lines);
    pinned_hit.rendered_meta = Arc::new(meta);

    click(&mut app, inner.x + 8, inner.y, KeyModifiers::NONE);
    app.interaction.last_click_info = None;
    assert!(clip.copies().is_empty());

    click(&mut app, inner.x + 9, inner.y, KeyModifiers::NONE);
    assert_eq!(clip.copies(), vec![payload.to_string()]);
    assert_eq!(app.interaction.last_copied_text.as_deref(), Some(payload));
    assert_eq!(
        app.dopamine
            .copy_flash
            .as_ref()
            .and_then(|flash| flash.slot_id),
        Some(expected_slot)
    );

    // Unfocused split pane requiring profile confirmation must not copy underneath the modal.
    let (mut guarded_app, guarded_clip) = setup_two_agent_app(true);
    guarded_app.execute_sidebar_command(":pin a2 2");
    guarded_app.switch_thread("a1");
    guarded_app.split.align_focus_with_active(Some("a1"));
    draw_frame_mut(&mut terminal, &mut guarded_app).unwrap();

    let (g_lines, g_meta, _) = build_code_fence_fixture();
    let g_idx = guarded_app
        .split
        .rendered_panes
        .iter()
        .position(|h| h.thread_id.as_deref() == Some("a2"))
        .expect("guarded pinned pane hit");
    let g_hit = &mut guarded_app.split.rendered_panes[g_idx];
    let g_inner = g_hit.content_inner.expect("guarded content_inner");
    g_hit.scroll_y = 0;
    g_hit.rendered_lines = Arc::new(g_lines);
    g_hit.rendered_meta = Arc::new(g_meta);

    click(
        &mut guarded_app,
        g_inner.x + 9,
        g_inner.y,
        KeyModifiers::NONE,
    );
    assert_eq!(
        guarded_app.top_modal(),
        Some(ActiveModal::ProfileEnterConfirm)
    );
    assert!(guarded_clip.copies().is_empty());
}

#[test]
fn side_question_modal_code_copy_click_and_drag_selection() {
    let (mut app, clip) = setup_two_agent_app(false);
    app.open_side_question_modal(SideQuestionContextMode::Btw, None);
    app.modals.side_question_mut().unwrap().exchanges = vec![SideQuestionExchange {
        question: "Show code".to_string(),
        thought: String::new(),
        answer: "```rust\nlet x = 1;\n```".to_string(),
        error: None,
    }];

    let mut terminal = Terminal::new(TestBackend::new(110, 28)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();

    let (lines, meta, payload) = build_code_fence_fixture();
    let body_area = {
        let hit = app
            .interaction
            .side_question_modal_hit_map
            .as_mut()
            .expect("side question hit map");
        hit.scroll_y = 0;
        hit.rendered_lines = lines;
        hit.rendered_meta = meta;
        hit.body_area
    };

    click(&mut app, body_area.x + 8, body_area.y, KeyModifiers::NONE);
    app.interaction.last_click_info = None;
    click(&mut app, body_area.x + 11, body_area.y, KeyModifiers::NONE);
    app.interaction.last_click_info = None;
    assert!(clip.copies().is_empty());

    click(&mut app, body_area.x + 10, body_area.y, KeyModifiers::NONE);
    assert_eq!(clip.copies(), vec![payload.to_string()]);
    assert_eq!(app.interaction.last_copied_text.as_deref(), Some(payload));
    assert!(app.dopamine.copy_flash.is_none());

    app.interaction.last_click_info = None;
    assert!(app.handle_mouse_event(mouse_ev(
        MouseEventKind::Down(MouseButton::Left),
        body_area.x,
        body_area.y,
        KeyModifiers::NONE,
    )));
    assert!(app.handle_mouse_event(mouse_ev(
        MouseEventKind::Drag(MouseButton::Left),
        body_area.x + 3,
        body_area.y + 4,
        KeyModifiers::NONE,
    )));
    assert!(app.handle_mouse_event(mouse_ev(
        MouseEventKind::Up(MouseButton::Left),
        body_area.x + 3,
        body_area.y + 4,
        KeyModifiers::NONE,
    )));
    assert_eq!(
        app.interaction
            .pane_selection
            .as_ref()
            .and_then(|s| s.selected_text.as_deref()),
        Some(payload)
    );
}

#[test]
fn end_to_end_markdown_parser_emits_copyable_chrome_and_rail_free_selection() {
    let palette = ThemePalette::from_preset(ThemePreset::CappuccinoDark);
    let parser = default_markdown_parser();

    let plain_tagged = parser.render_document(
        "```text\nalpha\n\nbeta\n```",
        Some(80),
        &palette,
        Style::default(),
        true,
        default_highlighter(),
        default_ansi_renderer(),
    );
    let (plain_lines, plain_meta) = wrap_tagged_lines_with_meta(plain_tagged, 80);
    let plain_texts: Vec<String> = plain_lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert_eq!(
        plain_texts,
        vec!["╭─ text ─ ⧉", "alpha", "", "beta", "╰───"]
    );
    assert!(plain_meta[0].is_fence_chrome);
    assert!(plain_meta[4].is_fence_chrome);
    assert_eq!(plain_meta[0].code_copy_at(9), Some("alpha\n\nbeta"));
    assert_eq!(
        extract_lines_selection(&plain_lines, &plain_meta, (0, 0), (4, 4)),
        "alpha\n\nbeta"
    );

    let rust_tagged = parser.render_document(
        "```rust\n    fn f() {}\n```",
        Some(80),
        &palette,
        Style::default(),
        true,
        default_highlighter(),
        default_ansi_renderer(),
    );
    let (rust_lines, rust_meta) = wrap_tagged_lines_with_meta(rust_tagged, 80);
    assert_eq!(rust_meta[0].code_copy_at(9), Some("    fn f() {}"));
    assert_eq!(
        extract_lines_selection(&rust_lines, &rust_meta, (0, 0), (2, 4)),
        "    fn f() {}"
    );

    let indented_tagged = parser.render_document(
        "- item\n\n  ```rust\n      let x = 1;\n  ```",
        Some(80),
        &palette,
        Style::default(),
        true,
        default_highlighter(),
        default_ansi_renderer(),
    );
    let (indented_lines, indented_meta) = wrap_tagged_lines_with_meta(indented_tagged, 80);
    let header_idx = indented_meta
        .iter()
        .position(|m| m.code_copy.is_some())
        .expect("indented fence header");
    assert_eq!(
        indented_meta[header_idx].code_copy_at(9),
        Some("    let x = 1;")
    );
    assert_eq!(
        extract_lines_selection(
            &indented_lines,
            &indented_meta,
            (header_idx, 0),
            (header_idx + 2, 4),
        ),
        "    let x = 1;"
    );

    let quote_tagged = parser.render_document(
        "> quoted one\n>\n> quoted two",
        Some(80),
        &palette,
        Style::default(),
        true,
        default_highlighter(),
        default_ansi_renderer(),
    );
    let (quote_lines, quote_meta) = wrap_tagged_lines_with_meta(quote_tagged, 80);
    assert_eq!(quote_meta[0].gutter_prefix_cols, 2);
    assert_eq!(
        extract_lines_selection(
            &quote_lines,
            &quote_meta,
            (0, 0),
            (quote_lines.len() - 1, 80)
        ),
        "quoted one\n\nquoted two"
    );

    let empty_tagged = parser.render_document(
        "```rust\n```",
        Some(80),
        &palette,
        Style::default(),
        true,
        default_highlighter(),
        default_ansi_renderer(),
    );
    let (empty_lines, empty_meta) = wrap_tagged_lines_with_meta(empty_tagged, 80);
    assert_eq!(
        empty_lines[0]
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect::<String>(),
        "╭─ rust ─"
    );
    assert!(empty_meta[0].code_copy.is_none());
    assert_eq!(empty_meta[0].code_copy_at(9), None);

    let ws_tagged = parser.render_document(
        "```rust\n   \n```",
        Some(80),
        &palette,
        Style::default(),
        true,
        default_highlighter(),
        default_ansi_renderer(),
    );
    let (ws_lines, ws_meta) = wrap_tagged_lines_with_meta(ws_tagged, 80);
    assert_eq!(
        ws_lines[0]
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect::<String>(),
        "╭─ rust ─"
    );
    assert!(ws_meta[0].code_copy.is_none());

    let mixed_tagged = parser.render_document(
        "Before\n\n```rust\nlet v = 1;\n```\n\nAfter",
        Some(80),
        &palette,
        Style::default(),
        true,
        default_highlighter(),
        default_ansi_renderer(),
    );
    let (mixed_lines, mixed_meta) = wrap_tagged_lines_with_meta(mixed_tagged, 80);
    assert_eq!(
        extract_lines_selection(
            &mixed_lines,
            &mixed_meta,
            (0, 0),
            (mixed_lines.len() - 1, 80)
        ),
        "Before\n\nlet v = 1;\n\nAfter"
    );
}

#[test]
fn live_draw_scrolled_fence_copy_tool_gutter_assistant_quote_and_empty_fence_noop() {
    let (mut app, clip) = setup_two_agent_app(false);
    let mut filler = String::new();
    for i in 1..=25 {
        filler.push_str(&format!("Filler line {i}\n\n"));
    }
    filler.push_str("```rust\nlet live = 42;\n```\n\n```rust\n```\n\n> assistant quote");
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![HydratedThread {
                id: "a1".to_string(),
                title: "Agent One".to_string(),
                custom_name: None,
                agent_provider: Some("agy".to_string()),
                turns: vec![HydratedTurn {
                    id: "t-live".to_string(),
                    role: "Assistant".to_string(),
                    content: filler,
                }],
                ..HydratedThread::default()
            }],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolInvoked {
            thread_id: "a1".to_string(),
            tool_name: "bash".to_string(),
            tool_call_id: Some("tc-err".to_string()),
            summary: Some("cargo test".to_string()),
            started_at_ms: None,
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolResult {
            thread_id: "a1".to_string(),
            tool_name: "bash".to_string(),
            output: "tool err 1\ntool err 2".to_string(),
            tool_call_id: Some("tc-err".to_string()),
            is_error: true,
            completed_at_ms: None,
        },
    );

    let mut terminal = Terminal::new(TestBackend::new(110, 26)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();

    // Scroll partway down so the rendered non-empty fence header is visible with scroll_y > 0.
    let target_row = app
        .interaction
        .last_rendered_meta
        .iter()
        .position(|m| m.code_copy.is_some())
        .expect("live rendered copy header");
    let scroll_y = target_row.saturating_sub(2);
    assert!(
        scroll_y > 0,
        "expected non-zero scroll_y for scrolled click test"
    );
    app.transcript_viewport_mut("a1").scroll_to_top();
    app.transcript_viewport_mut("a1").scroll_down(scroll_y);
    draw_frame_mut(&mut terminal, &mut app).unwrap();

    let right_inner = app.interaction.pane_rects.right_inner.expect("right_inner");
    let icon_col = app.interaction.last_rendered_meta[target_row]
        .code_copy
        .as_ref()
        .expect("live code_copy")
        .start_col;
    let viewport_y = right_inner.y + (target_row - app.interaction.last_transcript_scroll_y) as u16;
    click(
        &mut app,
        right_inner.x + icon_col as u16,
        viewport_y,
        KeyModifiers::NONE,
    );
    assert_eq!(clip.copies(), vec!["let live = 42;".to_string()]);
    assert!(app.dopamine.copy_flash.is_some());

    // Empty fence rendered live omits " ⧉" and clicking its header is a no-op.
    let empty_chrome_row = app
        .interaction
        .last_rendered_meta
        .iter()
        .enumerate()
        .skip(target_row + 1)
        .find(|(idx, m)| {
            m.is_fence_chrome
                && m.code_copy.is_none()
                && app.interaction.last_rendered_lines[*idx]
                    .spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
                    == "╭─ rust ─"
        })
        .map(|(idx, _)| idx)
        .expect("empty fence chrome header");
    let empty_y =
        right_inner.y + (empty_chrome_row - app.interaction.last_transcript_scroll_y) as u16;
    app.interaction.last_click_info = None;
    click(
        &mut app,
        right_inner.x + icon_col as u16,
        empty_y,
        KeyModifiers::NONE,
    );
    assert_eq!(clip.copies().len(), 1);

    // Blockquote under filler has 2-col "│ " gutter (or 4-col when directly prefixed by "✦ ").
    let quote_row = app
        .interaction
        .last_rendered_lines
        .iter()
        .position(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
                .contains("assistant quote")
        })
        .expect("blockquote row");
    assert_eq!(
        extract_lines_selection(
            &app.interaction.last_rendered_lines,
            &app.interaction.last_rendered_meta,
            (quote_row, 0),
            (quote_row, 80),
        ),
        "assistant quote"
    );

    // Expanded errored ToolCall output lines tag "│ " with gutter_prefix_cols = 2.
    let tool_row1 = app
        .interaction
        .last_rendered_lines
        .iter()
        .position(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
                .contains("tool err 1")
        })
        .expect("tool err 1 row");
    assert_eq!(
        app.interaction.last_rendered_meta[tool_row1].gutter_prefix_cols,
        2
    );
    assert_eq!(
        extract_lines_selection(
            &app.interaction.last_rendered_lines,
            &app.interaction.last_rendered_meta,
            (tool_row1, 0),
            (tool_row1 + 1, 80),
        ),
        "tool err 1\ntool err 2"
    );
}
