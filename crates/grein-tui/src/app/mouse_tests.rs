use super::*;
use crate::app::{App, ThreadItem};
use crate::engine_port::ThreadMeta;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

#[test]
fn mouse_wheel_over_sidebar_tree_scrolls_selection_not_pty_when_terminal_active() {
    let mut app = App::new();
    app.threads = vec![
        ThreadItem {
            id: "term-1".to_string(),
            title: "Shell".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "agent-2".to_string(),
            title: "Agent".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
    ];
    app.thread_meta.insert(
        "term-1".to_string(),
        ThreadMeta {
            thread_id: "term-1".to_string(),
            parent_thread_id: None,
            inherited_turn_count: 0,
            merged: false,
            kind: grein_core::ThreadKind::Terminal,
            cwd: None,
            git_branch: None,
            git_remote: None,
            git_dirty: 0,
            custom_name: None,
            agent_provider: None,
            workspace_root: None,
            ..ThreadMeta::default()
        },
    );
    app.thread_meta.insert(
        "agent-2".to_string(),
        ThreadMeta {
            thread_id: "agent-2".to_string(),
            parent_thread_id: None,
            inherited_turn_count: 0,
            merged: false,
            kind: grein_core::ThreadKind::Agent,
            cwd: None,
            git_branch: None,
            git_remote: None,
            git_dirty: 0,
            custom_name: None,
            agent_provider: None,
            workspace_root: None,
            ..ThreadMeta::default()
        },
    );
    app.active_thread_id = "term-1".to_string();
    app.sync_anchors();
    app.tree.select_index(0);
    app.set_focus(FocusedPane::Tree);

    let mut terminal = Terminal::new(TestBackend::new(110, 24)).unwrap();
    terminal
        .draw(|f| crate::render::render_app_mut(f, &mut app))
        .unwrap();
    app.pending_actions.clear();

    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 2,
        row: 2,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.tree.selected_index(), Some(1));
    assert!(
        app.pending_actions.is_empty(),
        "hovering sidebar tree should not dispatch PtyScroll: {:?}",
        app.pending_actions
    );

    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 2,
        row: 2,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.tree.selected_index(), Some(0));
    assert!(
        !app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::PtyScroll { .. })),
        "hovering sidebar tree should not dispatch PtyScroll: {:?}",
        app.pending_actions
    );
    app.pending_actions.clear();

    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 60,
        row: 5,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::PtyScroll {
            thread_id: "term-1".to_string(),
            delta: 3,
        })
    );
}

#[test]
fn settings_mouse_defers_to_higher_and_sibling_modals_and_help_scroll_clamps() {
    use crate::app::{AgentPickerModal, PendingProfileEnterConfirm};
    use crate::theme::SettingsModalTab;

    let mut app = App::new();
    app.open_theme_picker_on_tab(SettingsModalTab::Settings);
    let mut terminal = Terminal::new(TestBackend::new(110, 30)).unwrap();
    terminal
        .draw(|f| crate::render::render_app_mut(f, &mut app))
        .unwrap();
    assert!(app.settings_modal_hit_map.is_some());

    // 1. Settings modal mouse defers to pending_profile_enter, palette_active, agent_picker
    app.pending_profile_enter = Some(PendingProfileEnterConfirm {
        target_thread_id: "r2".to_string(),
        target_profile: "prod".to_string(),
        badge: "PROD".to_string(),
        badge_tone: None,
        enter_write: true,
    });
    assert!(!app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(app.theme_picker.is_some(), "outside click must not close settings behind confirm");
    app.pending_profile_enter = None;

    app.palette_active = true;
    assert!(!app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(app.theme_picker.is_some(), "outside click must not close settings behind palette");
    app.palette_active = false;

    app.agent_picker = Some(AgentPickerModal {
        selected_idx: 0,
        target_thread_id: "trunk".to_string(),
    });
    assert!(!app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(app.theme_picker.is_some(), "outside click must not close settings behind agent_picker");
    app.agent_picker = None;
    app.theme_picker = None;

    // 2. Help scroll clamps to help_max_scroll and defers when a higher-priority modal is open
    app.show_help_modal = true;
    app.help_max_scroll = 2;
    app.help_scroll_offset = 0;
    app.palette_active = true;
    assert!(!app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 40,
        row: 10,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.help_scroll_offset, 0, "higher-priority modal must block help wheel scroll");

    app.palette_active = false;
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 40,
        row: 10,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.help_scroll_offset, 2, "help wheel scroll must clamp to help_max_scroll");

    // 3. prepare_for_modal clears pane_selection.dragging and non-confirmation sibling modals
    app.pane_selection = Some(crate::selection::PaneSelection {
        pane: crate::selection::SelectionPane::Transcript,
        thread_id: Some("trunk".to_string()),
        anchor: (0, 0),
        focus: (1, 0),
        dragging: true,
        drag_moved: true,
        press_pos: None,
        cell_cols: None,
        selected_text: None,
    });
    app.open_command_palette("help");
    assert!(!app.show_help_modal);
    assert!(!app.pane_selection.as_ref().unwrap().dragging);
    assert_eq!(app.top_modal(), Some(crate::app::ActiveModal::Palette));
}
