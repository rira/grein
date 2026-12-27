use super::*;
use crate::app::{App, ThreadItem};
use crate::engine_port::ThreadMeta;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

#[test]
fn mouse_wheel_over_sidebar_tree_scrolls_selection_not_pty_when_terminal_active() {
    let mut app = App::new();
    app.thread_store.threads = vec![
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
    app.thread_store.thread_meta.insert(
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
    app.thread_store.thread_meta.insert(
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
    app.thread_store.active_thread_id = "term-1".to_string();
    app.sync_anchors();
    app.thread_store.tree.select_index(0);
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
    assert_eq!(app.thread_store.tree.selected_index(), Some(1));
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
    assert_eq!(app.thread_store.tree.selected_index(), Some(0));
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
    use crate::app::PendingProfileEnterConfirm;
    use crate::theme::SettingsModalTab;

    let mut app = App::new();
    app.open_theme_picker_on_tab(SettingsModalTab::Settings);
    let mut terminal = Terminal::new(TestBackend::new(110, 30)).unwrap();
    terminal
        .draw(|f| crate::render::render_app_mut(f, &mut app))
        .unwrap();
    assert!(app.interaction.settings_modal_hit_map.is_some());

    // 1. Settings modal mouse defers to pending_profile_enter, palette_active, agent_picker
    app.modals.set_profile_enter(PendingProfileEnterConfirm {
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
    assert!(
        app.theme_picker().is_some(),
        "outside click must not close settings behind confirm"
    );
    app.modals.clear_profile_enter();

    // Test higher-priority urgent modal or modal replacement via ModalHost
    app.modals.set_quit_confirm(crate::app::PendingQuitConfirm {
        active_terminals: 1,
        busy_agents: 0,
    });
    assert!(!app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(
        app.theme_picker().is_some(),
        "outside click must not close settings behind quit confirm"
    );
    app.modals.clear_quit_confirm();
    app.modals.active = None;

    // 2. Help scroll clamps to help_max_scroll and defers when a higher-priority modal is open
    app.modals.active = Some(crate::app::OverlayModal::Help(crate::app::HelpModalState {
        max_scroll: 2,
        ..Default::default()
    }));
    app.modals.set_quit_confirm(crate::app::PendingQuitConfirm {
        active_terminals: 1,
        busy_agents: 0,
    });
    assert!(!app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 40,
        row: 10,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(
        app.modals.help().unwrap().scroll_offset,
        0,
        "higher-priority modal must block help wheel scroll"
    );

    app.modals.clear_quit_confirm();
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 40,
        row: 10,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(
        app.modals.help().unwrap().scroll_offset,
        2,
        "help wheel scroll must clamp to help_max_scroll"
    );

    // 3. prepare_for_modal clears pane_selection.dragging and non-confirmation sibling modals
    app.interaction.pane_selection = Some(crate::selection::PaneSelection {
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
    assert!(!app.is_help_active());
    assert!(!app.interaction.pane_selection.as_ref().unwrap().dragging);
    assert_eq!(app.top_modal(), Some(crate::app::ActiveModal::Palette));
}

#[test]
fn settings_colors_mouse_click_ignores_category_headers_and_selects_scrolled_tokens() {
    use crate::theme::{color_row_token_index, SettingsModalTab};

    let mut app = App::new();
    app.open_theme_picker_on_tab(SettingsModalTab::Colors);
    let mut terminal = Terminal::new(TestBackend::new(90, 22)).unwrap();
    terminal
        .draw(|f| crate::render::render_app_mut(f, &mut app))
        .unwrap();
    let hit_map = app.interaction.settings_modal_hit_map.unwrap();
    assert_eq!(hit_map.scroll_offset, 0);

    // Visual row 0 is a category header ("Syntax & Markdown"); clicking it leaves selection at 0
    assert_eq!(color_row_token_index(0), None);
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: hit_map.list_area.x + 2,
        row: hit_map.list_area.y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.theme_picker().unwrap().color_selected, 0);

    // Scroll to the second category header ("Surface & Text" at visual row 8) and click next row (token 7 = bg)
    app.modals.settings_mut().unwrap().color_selected = 10;
    terminal
        .draw(|f| crate::render::render_app_mut(f, &mut app))
        .unwrap();
    let hit_map2 = app.interaction.settings_modal_hit_map.unwrap();
    let target_visual = 9usize; // token 7 = bg
    assert_eq!(color_row_token_index(target_visual), Some(7));
    assert!(target_visual >= hit_map2.scroll_offset);
    let rel_y = (target_visual - hit_map2.scroll_offset) as u16;
    assert!(rel_y < hit_map2.list_area.height);
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: hit_map2.list_area.x + 2,
        row: hit_map2.list_area.y + rel_y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.theme_picker().unwrap().color_selected, 7);
}

#[test]
fn queued_strip_hit_map_clears_on_switch_and_hydrate_and_refuses_draft_overwrite() {
    use crate::engine_port::{HydratedSession, HydratedThread, QueuedTurnSummary};
    use crate::render::queued_strip::QueuedStripItemHit;
    use crate::render::QueuedStripHitMap;
    use ratatui::layout::Rect;

    let mut app = App::new();
    app.thread_store.threads = vec![
        crate::app::ThreadItem {
            id: "t1".to_string(),
            title: "One".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        crate::app::ThreadItem {
            id: "t2".to_string(),
            title: "Two".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
    ];
    app.thread_store.active_thread_id = "t1".to_string();
    app.thread_store.thread_queued_turns.insert(
        "t1".to_string(),
        vec![QueuedTurnSummary {
            queue_id: "q-1".to_string(),
            content: "queued".to_string(),
            attachment_count: 0,
            created_at_ms: 1,
        }],
    );

    // Non-empty draft blocks pop_queued_prompt_by_id and click recall
    app.composer.input_buffer = "unsent draft".to_string();
    app.interaction.queued_strip_hit_map = Some(QueuedStripHitMap {
        thread_id: "t1".to_string(),
        area: Rect::new(0, 10, 80, 3),
        resume_rect: None,
        items: vec![QueuedStripItemHit {
            queue_id: "q-1".to_string(),
            rect: Rect::new(1, 11, 40, 1),
        }],
    });
    assert!(!app.pop_queued_prompt_by_id("t1", "q-1"));
    assert!(app.pending_actions.is_empty());
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("draft")));

    // Stale hit map for thread t1 must not fire when active thread is t2
    app.composer.input_buffer.clear();
    app.interaction.queued_strip_hit_map = Some(QueuedStripHitMap {
        thread_id: "t1".to_string(),
        area: Rect::new(0, 10, 80, 3),
        resume_rect: None,
        items: vec![QueuedStripItemHit {
            queue_id: "q-1".to_string(),
            rect: Rect::new(1, 11, 40, 1),
        }],
    });
    app.thread_store.active_thread_id = "t2".to_string();
    assert!(!app.try_handle_queued_strip_left_press(ratatui::layout::Position::new(2, 11)));
    assert!(app.pending_actions.is_empty());

    // switch_thread clears queued_strip_hit_map
    app.interaction.queued_strip_hit_map = Some(QueuedStripHitMap {
        thread_id: "t2".to_string(),
        area: Rect::new(0, 10, 80, 3),
        resume_rect: None,
        items: Vec::new(),
    });
    app.switch_thread("t1");
    assert!(app.interaction.queued_strip_hit_map.is_none());

    // apply_hydrated_session clears queued_strip_hit_map
    app.interaction.queued_strip_hit_map = Some(QueuedStripHitMap {
        thread_id: "t1".to_string(),
        area: Rect::new(0, 10, 80, 3),
        resume_rect: None,
        items: Vec::new(),
    });
    crate::runner::apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t1".to_string(),
            threads: vec![HydratedThread {
                id: "t1".to_string(),
                title: "One".to_string(),
                ..HydratedThread::default()
            }],
        },
    );
    assert!(app.interaction.queued_strip_hit_map.is_none());
}

#[test]
fn leaving_composer_via_focus_tree_or_set_focus_promotes_deferred_permissions() {
    let mut app = App::new();
    app.thread_store.active_thread_id = "t1".to_string();
    app.thread_store.threads = vec![crate::app::ThreadItem {
        id: "t1".to_string(),
        title: "One".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    }];
    app.set_focus(FocusedPane::Composer);
    app.composer.input_buffer = "typing draft".to_string();
    let mut p1 = crate::app::PendingPermission::simple("perm-1", "Allow?");
    p1.thread_id = Some("t1".to_string());
    app.push_permission(p1);
    assert!(
        app.active_permission().is_none(),
        "must defer while typing in Composer"
    );

    app.set_focus(FocusedPane::Transcript);
    assert_eq!(
        app.active_permission().map(|p| p.request_id.as_str()),
        Some("perm-1")
    );

    // Also test focus_tree() via set_focus(FocusedPane::Tree)
    app.modals.take_active_permission();
    app.set_focus(FocusedPane::Composer);
    app.composer.input_buffer = "another draft".to_string();
    let mut p2 = crate::app::PendingPermission::simple("perm-2", "Allow 2?");
    p2.thread_id = Some("t1".to_string());
    app.push_permission(p2);
    assert!(app.active_permission().is_none());

    app.set_focus(FocusedPane::Tree);
    assert_eq!(
        app.active_permission().map(|p| p.request_id.as_str()),
        Some("perm-2")
    );
}

#[test]
fn queued_strip_click_begins_in_place_edit_and_respects_draft_guard() {
    use crate::engine_port::QueuedTurnSummary;
    use crate::render::queued_strip::QueuedStripItemHit;
    use crate::render::QueuedStripHitMap;
    use ratatui::layout::{Position, Rect};

    let mut app = App::new();
    app.thread_store.active_thread_id = "t1".to_string();
    app.thread_store.threads = vec![crate::app::ThreadItem {
        id: "t1".to_string(),
        title: "One".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    }];
    app.thread_store.thread_queued_turns.insert(
        "t1".to_string(),
        vec![
            QueuedTurnSummary {
                queue_id: "q-1".to_string(),
                content: "first".to_string(),
                attachment_count: 0,
                created_at_ms: 1,
            },
            QueuedTurnSummary {
                queue_id: "q-2".to_string(),
                content: "second".to_string(),
                attachment_count: 0,
                created_at_ms: 2,
            },
            QueuedTurnSummary {
                queue_id: "q-3".to_string(),
                content: "third".to_string(),
                attachment_count: 0,
                created_at_ms: 3,
            },
        ],
    );
    app.interaction.queued_strip_hit_map = Some(QueuedStripHitMap {
        thread_id: "t1".to_string(),
        area: Rect::new(0, 10, 80, 4),
        resume_rect: None,
        items: vec![QueuedStripItemHit {
            queue_id: "q-1".to_string(),
            rect: Rect::new(1, 11, 40, 1),
        }],
    });

    app.composer.input_buffer = "unsent draft".to_string();
    assert!(!app.try_handle_queued_strip_left_press(Position::new(2, 11)));
    assert!(app.composer.editing_queued.is_none());
    assert!(app.pending_actions.is_empty());

    app.composer.input_buffer.clear();
    assert!(app.try_handle_queued_strip_left_press(Position::new(2, 11)));
    assert_eq!(app.composer.input_buffer, "first");
    assert_eq!(app.thread_store.thread_queued_turns["t1"].len(), 3);
    assert!(app.pending_actions.is_empty());

    app.composer.input_buffer = "first edited".to_string();
    app.submit_composer_prompt("first edited");
    let order: Vec<&str> = app.thread_store.thread_queued_turns["t1"]
        .iter()
        .map(|i| i.queue_id.as_str())
        .collect();
    assert_eq!(order, vec!["q-1", "q-2", "q-3"]);
    assert_eq!(
        app.thread_store.thread_queued_turns["t1"][0].content,
        "first edited"
    );
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::EditQueuedPrompt {
            thread_id: "t1".to_string(),
            queue_id: "q-1".to_string(),
            prompt: "first edited".to_string(),
        })
    );
}

#[test]
fn esc_cancels_queued_edit_without_cancelling_turn_or_removing_item() {
    use crate::engine_port::QueuedTurnSummary;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let mut app = App::new();
    app.thread_store.active_thread_id = "t1".to_string();
    app.thread_store.threads = vec![crate::app::ThreadItem {
        id: "t1".to_string(),
        title: "One".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    }];
    app.thread_store
        .thread_statuses
        .insert("t1".to_string(), "streaming".to_string());
    app.thread_store.thread_queued_turns.insert(
        "t1".to_string(),
        vec![QueuedTurnSummary {
            queue_id: "q-1".to_string(),
            content: "keep me".to_string(),
            attachment_count: 0,
            created_at_ms: 1,
        }],
    );

    app.set_focus(FocusedPane::Composer);
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE)));
    assert_eq!(app.composer.input_buffer, "keep me");
    assert!(app.composer.editing_queued.is_some());

    app.composer.input_buffer = "changed".to_string();
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(app.composer.editing_queued.is_none());
    assert!(app.composer.input_buffer.is_empty());
    assert!(app.pending_actions.is_empty());
    assert_eq!(
        app.thread_store.thread_queued_turns["t1"][0].content,
        "keep me"
    );
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Cancelled queued edit")
    );
}

#[test]
fn steer_reliability_permission_required_paused_draft_empty_toast_and_slash_command() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let mut app = App::new();
    app.thread_store.active_thread_id = "t1".to_string();
    app.thread_store.threads = vec![crate::app::ThreadItem {
        id: "t1".to_string(),
        title: "One".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    }];
    app.set_focus(FocusedPane::Composer);

    app.thread_store
        .thread_statuses
        .insert("t1".to_string(), "permission_required".to_string());
    assert!(!app.is_thread_busy("t1"));
    assert!(app.is_thread_busy_or_permission("t1"));

    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL)));
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Type a message to steer")
    );
    assert!(app.pending_actions.is_empty());

    app.thread_store
        .thread_statuses
        .insert("t1".to_string(), "idle".to_string());
    app.thread_store
        .thread_queue_paused
        .insert("t1".to_string());
    app.composer.input_buffer = "steer while paused".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL)));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SteerPrompt {
            thread_id: "t1".to_string(),
            prompt: "steer while paused".to_string(),
            attachments: Vec::new(),
        })
    );

    app.thread_store.thread_queue_paused.clear();
    assert!(app.execute_slash_command("/steer hi", false));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SteerPrompt {
            thread_id: "t1".to_string(),
            prompt: "hi".to_string(),
            attachments: Vec::new(),
        })
    );
}
