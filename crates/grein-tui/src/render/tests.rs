use super::*;
use crate::app::{
    AgentPickerModal, App, ConfigPickerModal, FocusedPane, PendingPermission, PendingQuitConfirm,
    PendingThreadDelete, PendingWorktreeDelete, ThreadItem,
};
use crate::theme::{ThemePickerModal, ThemePreset};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use std::collections::BTreeMap;

#[test]
fn test_composer_multiline_auto_grow_and_scroll() {
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut app = App::new();
    app.input_buffer = "line1\nline2\nline3\nline4".to_string();

    terminal.draw(|f| render_app(f, &app)).unwrap();

    let buf = terminal.backend().buffer();
    let mut rendered = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            rendered.push_str(buf[(x, y)].symbol());
        }
        rendered.push('\n');
    }

    assert!(rendered.contains("line1"));
    assert!(rendered.contains("line2"));
    assert!(rendered.contains("line3"));
    assert!(rendered.contains("line4"));
}

#[test]
fn test_render_writes_max_scroll_renders_popup_and_tree_status() {
    let backend = TestBackend::new(110, 28);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut app = App::new();
    app.active_thread_id = "t-1".to_string();
    app.threads = vec![
        ThreadItem {
            id: "t-1".to_string(),
            title: "Trunk".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "t-2".to_string(),
            title: "Side".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
    ];
    app.thread_statuses
        .insert("t-1".to_string(), "streaming".to_string());
    app.thread_statuses
        .insert("t-2".to_string(), "error".to_string());
    app.active_transcript_md = (0..40)
        .map(|i| format!("Line {i}: long wrapped content for testing transcript scroll"))
        .collect::<Vec<_>>()
        .join("\n");
    app.sync_anchors();

    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let vp = app.transcript_viewport("t-1");
    assert!(vp.max_scroll() > 0);
    assert_eq!(vp.scroll_offset(), vp.max_scroll());

    let expected_before = vp.max_scroll();
    app.set_focus(FocusedPane::Transcript);
    app.handle_key_event(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Up,
        crossterm::event::KeyModifiers::NONE,
    ));
    assert_eq!(app.active_transcript_scroll_offset(), expected_before - 1);

    app.push_permission(PendingPermission {
        request_id: "r1".to_string(),
        description: "Allow shell execution?".to_string(),
    });
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();

    let buf = terminal.backend().buffer();
    let mut screen = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            screen.push_str(buf[(x, y)].symbol());
        }
        screen.push('\n');
    }
    assert!(screen.contains("Permission Required"));
    assert!(screen.contains("[y] Allow  [n] Deny"));
    assert!(!screen.contains("Blackboard"));
    assert!(screen.contains("●"));
    assert!(screen.contains("⚠"));
    assert!(screen.contains("WRITE · AGENT"));
    assert!(screen.contains("Esc cancel · Ctrl+G manage · Alt+Z sidebar"));
    assert!(!screen.contains("Enter: Send"));
}

#[test]
fn all_modals_render_without_panic_on_zero_sized_terminal() {
    type ModalCase = (&'static str, fn(&mut App));
    let cases: [ModalCase; 8] = [
        ("pending_permission", |app| {
            app.pending_permission = Some(PendingPermission {
                request_id: "req-1".to_string(),
                description: "Allow tool execution?".to_string(),
            });
        }),
        ("show_help_modal", |app| {
            app.show_help_modal = true;
        }),
        ("theme_picker", |app| {
            app.theme_picker = Some(ThemePickerModal {
                selected_idx: 0,
                original_preset: ThemePreset::default(),
                original_overrides: BTreeMap::new(),
            });
        }),
        ("agent_picker", |app| {
            app.agent_picker = Some(AgentPickerModal {
                selected_idx: 0,
                target_thread_id: "t-1".to_string(),
            });
        }),
        ("config_picker", |app| {
            app.config_picker = Some(ConfigPickerModal {
                thread_id: "t-1".to_string(),
                config_id: "model".to_string(),
                title: "Model".to_string(),
                current_value: "default".to_string(),
                options: Vec::new(),
                selected_index: 0,
                set_default: false,
            });
        }),
        ("pending_worktree_delete", |app| {
            app.pending_worktree_delete = Some(PendingWorktreeDelete {
                path: "/tmp/wt".to_string(),
                label: "wt-1".to_string(),
                dirty_count: 1,
                attached_count: 1,
                force: false,
            });
        }),
        ("pending_thread_delete", |app| {
            app.pending_thread_delete = Some(PendingThreadDelete {
                thread_id: "t-1".to_string(),
                title: "Thread".to_string(),
            });
        }),
        ("pending_quit_confirm", |app| {
            app.pending_quit_confirm = Some(PendingQuitConfirm {
                active_terminals: 1,
                busy_agents: 1,
            });
        }),
    ];

    for (name, setup) in cases {
        for (w, h) in [(80, 0), (0, 24), (0, 0)] {
            let mut app = App::new();
            setup(&mut app);
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                terminal.draw(|f| render_app(f, &app)).unwrap();
            }));
            assert!(
                result.is_ok(),
                "modal '{name}' panicked on ({w}, {h}) terminal"
            );
        }
    }
}

#[test]
fn composer_cursor_is_not_placed_out_of_bounds_on_tiny_rects() {
    for (w, h) in [(2, 10), (1, 10), (80, 2), (80, 3)] {
        let mut app = App::new();
        app.set_focus(FocusedPane::Composer);
        app.input_buffer = "hello world".to_string();
        app.cursor_position = app.input_buffer.len();

        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();

        assert!(
            app.pane_rects.composer_inner.is_none(),
            "expected no composer_inner on ({w}, {h}), got {:?}",
            app.pane_rects.composer_inner
        );
        let pos = terminal.get_cursor_position().unwrap();
        assert!(
            pos.x < w && pos.y < h && pos == ratatui::layout::Position::new(0, 0),
            "cursor should not be placed on border or out of bounds for ({w}, {h}), got {pos:?}"
        );
    }

    let mut app = App::new();
    app.set_focus(FocusedPane::Composer);
    app.input_buffer = "hello".to_string();
    app.cursor_position = 5;
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let inner = app
        .pane_rects
        .composer_inner
        .expect("80x24 should have composer_inner");
    let pos = terminal.get_cursor_position().unwrap();
    assert!(
        inner.contains(pos),
        "cursor {pos:?} must stay strictly within composer_inner {inner:?}"
    );
}
