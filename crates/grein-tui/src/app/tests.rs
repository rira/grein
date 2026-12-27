use super::*;
use crate::engine_port::ThreadMeta;
pub use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn multi_root_app() -> App {
    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "r1".to_string(),
            threads: vec![
                ThreadItem {
                    id: "r1".to_string(),
                    title: "Root 1".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
                ThreadItem {
                    id: "b1".to_string(),
                    title: "Branch 1A".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
                ThreadItem {
                    id: "g1".to_string(),
                    title: "Grand 1A1".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
                ThreadItem {
                    id: "b2".to_string(),
                    title: "Branch 1B".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
                ThreadItem {
                    id: "r2".to_string(),
                    title: "Root 2".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
                ThreadItem {
                    id: "r2b".to_string(),
                    title: "Root 2 Branch".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
                ThreadItem {
                    id: "r3".to_string(),
                    title: "Lone Root 3".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
            ],
            ..ThreadStore::default()
        },
        ..App::default()
    };
    app.thread_store.thread_meta.insert(
        "r1".to_string(),
        ThreadMeta {
            thread_id: "r1".to_string(),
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
    app.thread_store.thread_meta.insert(
        "b1".to_string(),
        ThreadMeta {
            thread_id: "b1".to_string(),
            parent_thread_id: Some("r1".to_string()),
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
    app.thread_store.thread_meta.insert(
        "g1".to_string(),
        ThreadMeta {
            thread_id: "g1".to_string(),
            parent_thread_id: Some("b1".to_string()),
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
    app.thread_store.thread_meta.insert(
        "b2".to_string(),
        ThreadMeta {
            thread_id: "b2".to_string(),
            parent_thread_id: Some("r1".to_string()),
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
    app.thread_store.thread_meta.insert(
        "r2".to_string(),
        ThreadMeta {
            thread_id: "r2".to_string(),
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
    app.thread_store.thread_meta.insert(
        "r2b".to_string(),
        ThreadMeta {
            thread_id: "r2b".to_string(),
            parent_thread_id: Some("r2".to_string()),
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
    app.thread_store.thread_meta.insert(
        "r3".to_string(),
        ThreadMeta {
            thread_id: "r3".to_string(),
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
    app.sync_anchors();
    app.select_active_thread_in_tree();
    app
}

#[test]
fn test_initial_focus_is_composer() {
    let app = App::default();
    assert_eq!(app.focused_pane(), FocusedPane::Composer);
    assert_eq!(app.interaction.focused_pane, FocusedPane::Composer);
}

#[test]
fn test_focus_next_prev_ctrl_g_and_esc_toggle_composer_tree() {
    let mut app = App::default();
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    app.focus_next();
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    app.focus_prev();
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    app.handle_key_event(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    app.handle_key_event(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Idle Esc in Composer stays in WRITE mode; Ctrl+G enters MANAGE (F6/Alt+G dropped),
    // and Esc in MANAGE returns to WRITE mode.
    app.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    assert!(!app.handle_key_event(KeyEvent::new(KeyCode::F(6), KeyModifiers::NONE)));
    assert!(!app.handle_key_event(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::ALT)));
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    app.handle_key_event(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    app.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    app.thread_store.thread_statuses.insert(
        app.thread_store.active_thread_id.clone(),
        "streaming".to_string(),
    );
    app.handle_key_event(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    assert!(app.pending_actions.is_empty());

    app.handle_key_event(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    assert_eq!(app.focused_pane(), FocusedPane::Composer);
    app.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CancelTurn {
            thread_id: app.thread_store.active_thread_id.clone(),
        })
    );
}

#[test]
fn test_tab_switches_manage_views_and_cycle_branch_within_active_root() {
    let mut app = multi_root_app();
    assert_eq!(app.active_thread_id(), "r1");

    // In WRITE (Composer), Tab does not hijack branches across threads
    app.handle_key_event(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.active_thread_id(), "r1");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // cycle_branch_in_active_root still traverses [r1, b1, g1, b2] within r1 subtree
    app.cycle_branch_in_active_root(true);
    assert_eq!(app.active_thread_id(), "b1");
    app.cycle_branch_in_active_root(true);
    assert_eq!(app.active_thread_id(), "g1");
    app.cycle_branch_in_active_root(true);
    assert_eq!(app.active_thread_id(), "b2");
    app.cycle_branch_in_active_root(true);
    assert_eq!(app.active_thread_id(), "r1");

    app.cycle_branch_in_active_root(false);
    assert_eq!(app.active_thread_id(), "b2");

    // Lone root with no children stays a no-op
    app.switch_thread("r3");
    app.cycle_branch_in_active_root(true);
    assert_eq!(app.active_thread_id(), "r3");

    // In MANAGE (Tree), Tab toggles Grein <-> Worktrees
    app.set_focus(FocusedPane::Tree);
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Grein);
    app.handle_key_event(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Worktrees);
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    app.handle_key_event(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Grein);
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
}

#[test]
fn test_manage_j_k_and_alt_number_switch_roots_with_altgr_guard() {
    let mut app = multi_root_app();
    app.switch_thread("g1"); // nested grandchild under r1
    app.set_focus(FocusedPane::Tree);

    app.handle_key_event(KeyEvent::new(KeyCode::Char('J'), KeyModifiers::SHIFT));
    assert_eq!(app.active_thread_id(), "r2");
    assert_eq!(app.focused_pane(), FocusedPane::Tree);

    app.handle_key_event(KeyEvent::new(KeyCode::Char('J'), KeyModifiers::NONE));
    assert_eq!(app.active_thread_id(), "r3");

    app.handle_key_event(KeyEvent::new(KeyCode::Char('J'), KeyModifiers::NONE));
    assert_eq!(app.active_thread_id(), "r1");

    app.handle_key_event(KeyEvent::new(KeyCode::Char('K'), KeyModifiers::SHIFT));
    assert_eq!(app.active_thread_id(), "r3");

    app.handle_key_event(KeyEvent::new(KeyCode::Char('K'), KeyModifiers::NONE));
    assert_eq!(app.active_thread_id(), "r2");

    // Alt+1..3 in WRITE no longer hijack roots; Ctrl+G 1..3 jumps to roots cleanly; AltGr (Ctrl+Alt) inserts char
    app.set_focus(FocusedPane::Composer);
    assert!(!app.handle_key_event(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::ALT)));
    assert_eq!(app.active_thread_id(), "r2");
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL)));
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::NONE)));
    assert_eq!(app.active_thread_id(), "r3");
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL)));
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE)));
    assert_eq!(app.active_thread_id(), "r1");
    app.handle_key_event(KeyEvent::new(
        KeyCode::Char('2'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    ));
    assert_eq!(app.active_thread_id(), "r1");
    assert_eq!(app.composer_input(), "2");
}

#[test]
fn test_global_transcript_scroll_from_composer_and_tree_preview() {
    let mut app = multi_root_app();
    app.transcript_viewport_mut("r1").set_max_scroll(100);
    app.transcript_viewport_mut("r1").scroll_to_bottom();
    app.transcript_viewport_mut("b1").set_max_scroll(80);
    app.transcript_viewport_mut("b1").scroll_to_bottom();

    // From Composer (WRITE): PageUp/PageDown scroll active thread r1 (Alt+K/J unbound by default); plain Home/End still operate
    app.set_focus(FocusedPane::Composer);
    app.composer.input_buffer = "draft".to_string();
    app.composer.cursor_position = 2;
    assert!(!app.handle_key_event(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::ALT)));
    assert_eq!(app.transcript_viewport("r1").scroll_offset(), 100);
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE)));
    assert_eq!(app.transcript_viewport("r1").scroll_offset(), 90);
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE)));
    assert_eq!(app.transcript_viewport("r1").scroll_offset(), 100);

    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE)));
    assert_eq!(app.composer.cursor_position, 0);
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::End, KeyModifiers::NONE)));
    assert_eq!(app.composer.cursor_position, 5);
    assert_eq!(app.transcript_viewport("r1").scroll_offset(), 100);

    // From Tree previewing b1 (MANAGE): Ctrl+U/D half-page and Ctrl+B/F full-page scroll b1
    app.set_focus(FocusedPane::Tree);
    app.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert_eq!(app.active_thread_id(), "r1");
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)));
    assert_eq!(app.transcript_viewport("b1").scroll_offset(), 70);
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL)));
    assert_eq!(app.transcript_viewport("b1").scroll_offset(), 50);
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL)));
    assert_eq!(app.transcript_viewport("b1").scroll_offset(), 70);
    assert_eq!(app.transcript_viewport("r1").scroll_offset(), 100);
}

#[test]
fn test_composer_typing_immunity_for_q_and_brackets() {
    let mut app = App::new();
    app.set_focus(FocusPane::Composer);

    app.handle_key_event(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
    app.handle_key_event(KeyEvent::new(KeyCode::Char('['), KeyModifiers::NONE));
    app.handle_key_event(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::NONE));

    assert!(!app.should_quit());
    assert_eq!(app.composer_content(), "q[]");
}

#[test]
fn test_ctrl_q_and_ctrl_c_safe_in_composer_and_only_ctrl_c_quits_in_manage() {
    let mut app1 = App::new();
    app1.handle_key_event(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
    assert!(!app1.should_quit());

    app1.composer.input_buffer = "unsent draft".to_string();
    app1.composer.cursor_position = app1.composer.input_buffer.len();
    app1.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(!app1.should_quit());
    assert_eq!(app1.composer_content(), "");
    assert_eq!(
        app1.interaction.status_notice.as_deref(),
        Some("Cleared input")
    );

    app1.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(!app1.should_quit());
    assert_eq!(
        app1.interaction.status_notice.as_deref(),
        Some("Use /:quit (or :q) to exit")
    );

    app1.handle_key_event(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    assert_eq!(app1.focused_pane(), FocusedPane::Tree);
    app1.worktree_panel.sidebar_view = SidebarView::Grein;
    app1.handle_key_event(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
    assert!(!app1.should_quit());
    assert!(app1.top_modal().is_none());
    assert!(app1.modals.quit_confirm().is_none());

    app1.worktree_panel.sidebar_view = SidebarView::Worktrees;
    app1.handle_key_event(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
    assert!(!app1.should_quit());
    assert!(app1.top_modal().is_none());
    assert!(app1.modals.quit_confirm().is_none());

    app1.worktree_panel.sidebar_view = SidebarView::Grein;
    app1.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(app1.should_quit());

    let mut app_transcript = App::new();
    app_transcript.set_focus(FocusedPane::Transcript);
    app_transcript.handle_key_event(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
    assert!(!app_transcript.should_quit());
    assert!(app_transcript.top_modal().is_none());
    assert!(app_transcript.modals.quit_confirm().is_none());
    app_transcript.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(app_transcript.should_quit());
}

#[test]
fn test_composer_input_routing() {
    let mut app = App::default();
    app.set_focus(FocusedPane::Tree);

    // Input ignored when not in Composer
    app.handle_key_event(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
    assert_eq!(app.composer_input(), "");

    // Focus Composer
    app.set_focus(FocusedPane::Composer);
    app.handle_key_event(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));
    app.handle_key_event(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
    assert_eq!(app.composer_input(), "hi");
    assert_eq!(app.composer.cursor_position, 2);

    app.handle_key_event(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    assert_eq!(app.composer_input(), "h");
    assert_eq!(app.composer.cursor_position, 1);
}

#[test]
fn test_composer_command_parsing_and_root_join_guard() {
    let mut app = App::default();
    app.thread_store.active_thread_id = "t-main".to_string();

    app.composer.input_buffer = "!cargo test".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();
    app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.thread_store.active_transcript_md.contains("cargo test"));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::RunShell {
            thread_id: "t-main".to_string(),
            command: "cargo test".to_string(),
        })
    );

    app.composer.input_buffer = "/:branch feature-x".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();
    app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ForkBranch {
            source_thread_id: "t-main".to_string(),
            title: Some("feature-x".to_string()),
        })
    );

    app.composer.input_buffer = "/:fork".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();
    app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ForkBranch {
            source_thread_id: "t-main".to_string(),
            title: None,
        })
    );

    // /:join on a root context sets status_notice without emitting MergeBranch; retired Tree 'm' is a no-op
    app.composer.input_buffer = "/:join".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();
    app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.pending_actions.is_empty());
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Cannot join a root context (no parent branch)")
    );

    app.interaction.status_notice = None;
    app.set_focus(FocusedPane::Tree);
    app.handle_key_event(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));
    assert!(app.pending_actions.is_empty());
    assert_eq!(app.interaction.status_notice, None);

    app.set_focus(FocusedPane::Composer);
    app.thread_store
        .thread_statuses
        .insert("t-main".to_string(), "idle".to_string());
    app.composer.input_buffer = "explain tree".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();
    app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app
        .thread_store
        .active_transcript_md
        .contains("# User: explain tree"));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::SendPrompt {
            thread_id: "t-main".to_string(),
            prompt: "explain tree".to_string(),
        })
    );

    app.composer.input_buffer = "/:quit".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();
    app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(!app.should_quit());
    assert!(app.modals.quit_confirm().is_some());
    app.handle_key_event(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert!(app.should_quit());
}

#[test]
fn test_permission_modal_intercepts_keys_and_queues_multiple() {
    let mut app = App::default();
    app.push_permission(PendingPermission::simple("req-1", "Run git status"));
    app.push_permission(PendingPermission::simple("req-2", "Write file"));

    app.handle_key_event(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert_eq!(app.composer_input(), "");
    assert!(app.pending_actions.is_empty());

    // Within 400ms grace window, rapid 'y'/'n' keys must be ignored without resolving.
    app.handle_key_event(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert!(app.pending_actions.is_empty());
    assert_eq!(
        app.active_permission().map(|p| p.request_id.as_str()),
        Some("req-1")
    );

    // After grace window expires, 'y' approves req-1 and advances to req-2.
    app.expire_active_permission_grace_for_test();
    app.handle_key_event(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResolvePermissionDecision(
            crate::engine_port::PermissionDecisionPayload::with_option(
                "req-1",
                true,
                None,
                Some(crate::engine_port::PermissionDecisionScope::Once),
            )
        ))
    );
    assert_eq!(
        app.active_permission().map(|p| p.request_id.as_str()),
        Some("req-2")
    );

    // Esc defers req-2 without denying; :permissions re-opens it; explicit 'n' after grace denies.
    app.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.pending_actions.is_empty());
    assert!(app.active_permission().is_none());
    assert_eq!(app.modals.deferred_permission_count(), 1);
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.to_ascii_lowercase().contains("deferred")));

    assert!(app.execute_slash_command("/permissions", false));
    assert_eq!(
        app.active_permission().map(|p| p.request_id.as_str()),
        Some("req-2")
    );
    // Within new grace window, 'n' is ignored; after expiring grace, 'n' denies req-2.
    app.handle_key_event(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
    assert!(app.pending_actions.is_empty());
    assert!(app.active_permission().is_some());

    app.expire_active_permission_grace_for_test();
    app.handle_key_event(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResolvePermissionDecision(
            crate::engine_port::PermissionDecisionPayload::with_option(
                "req-2",
                false,
                None,
                Some(crate::engine_port::PermissionDecisionScope::Once),
            )
        ))
    );
    assert!(app.active_permission().is_none());
}

#[test]
fn test_tree_fork_and_enter_switches_thread_to_composer() {
    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "t-1".to_string(),
            active_transcript_md: "# User: root\n\n".to_string(),
            threads: vec![
                ThreadItem {
                    id: "t-1".to_string(),
                    title: "Root".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
                ThreadItem {
                    id: "t-2".to_string(),
                    title: "Branch".to_string(),
                    custom_name: None,
                    anchors: Vec::new(),
                },
            ],
            ..ThreadStore::default()
        },
        ..App::default()
    };
    app.thread_store
        .thread_transcripts
        .insert("t-1".to_string(), "# User: root\n\n".to_string());
    app.thread_store
        .thread_transcripts
        .insert("t-2".to_string(), "# User: branch\n\n".to_string());
    app.sync_anchors();

    // Ctrl+N no longer hijacks Composer in WRITE mode
    assert!(!app.handle_key_event(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL)));
    assert!(app.pending_actions.is_empty());

    app.set_focus(FocusedPane::Tree);
    app.handle_key_event(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ForkBranch {
            source_thread_id: "t-1".to_string(),
            title: None,
        })
    );

    let t2_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, crate::ui::tree::TreeNode::Thread(t) if t.id == "t-2"))
        .unwrap();
    app.thread_store.tree.select_index(t2_idx);
    app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

    assert_eq!(app.active_thread_id(), "t-2");
    assert!(app.thread_store.active_transcript_md.contains("branch"));
    assert_eq!(app.focused_pane(), FocusedPane::Composer);
}

#[test]
fn test_bindable_fork_and_worktree_guard_group_threads() {
    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "g1".to_string(),
            threads: vec![ThreadItem {
                id: "g1".to_string(),
                title: "Backend".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..ThreadStore::default()
        },
        ..App::default()
    };
    app.thread_store.thread_meta.insert(
        "g1".to_string(),
        crate::engine_port::ThreadMeta {
            thread_id: "g1".to_string(),
            kind: grein_core::ThreadKind::Group,
            ..Default::default()
        },
    );

    app.execute_bindable_action(crate::keymap::BindableAction::Worktree);
    assert!(app.pending_actions.is_empty(), "{:?}", app.pending_actions);
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|s| s.to_ascii_lowercase().contains("group")));

    app.interaction.status_notice = None;
    app.execute_bindable_action(crate::keymap::BindableAction::ForkThread);
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateAgentThread {
            title: None,
            cwd: None,
            parent_thread_id: Some("g1".to_string()),
            agent_provider: None,
        })
    );
}

#[test]
fn test_detach_friendly_quit_and_version_mismatch_notice() {
    let mut standalone = App::new();
    standalone
        .thread_store
        .thread_statuses
        .insert("t-1".to_string(), "streaming".to_string());
    standalone.request_quit_with_confirm();
    assert!(!standalone.should_quit());
    assert!(standalone.modals.quit_confirm().is_some());

    let services = TuiServices::default()
        .with_attached_to_daemon(true)
        .with_server_version_mismatch(Some(("0.8.0".to_string(), "0.9.0".to_string())));
    let mut attached = App::with_services(services);
    assert!(attached
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|s| s.contains("0.9.0")
            && s.contains("0.8.0")
            && s.contains("/:reload --server")));
    attached
        .thread_store
        .thread_statuses
        .insert("t-1".to_string(), "streaming".to_string());
    attached.request_quit_with_confirm();
    assert!(attached.should_quit());
    assert!(attached.modals.quit_confirm().is_none());
    assert_eq!(
        attached.interaction.status_notice.as_deref(),
        Some("Detached from background server — sessions continue running")
    );
}

#[test]
fn test_switch_thread_triggers_autocomplete_fetch_when_cwd_differs() {
    let mut app = multi_root_app();
    app.thread_store.thread_meta.get_mut("r1").unwrap().cwd = Some("/tmp/repo-a".to_string());
    app.thread_store.thread_meta.get_mut("r2").unwrap().cwd = Some("/tmp/repo-b".to_string());
    app.thread_store.thread_meta.get_mut("b1").unwrap().cwd = Some("/tmp/repo-a".to_string());

    app.switch_thread("b1");
    assert!(
        !app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::FetchAutocompleteContext { .. })),
        "same cwd should not queue FetchAutocompleteContext"
    );

    app.switch_thread("r2");
    assert_eq!(
        app.pending_actions.pop_back(),
        Some(AppAction::FetchAutocompleteContext {
            cwd: Some("/tmp/repo-b".to_string()),
            generation: 1,
        })
    );
}

#[test]
fn help_modal_paste_target_requires_filter_active() {
    let mut app = App::default();
    app.modals.active = Some(super::OverlayModal::Help(Default::default()));
    assert_eq!(app.current_paste_modal_tag(), super::PasteModalTag::None);

    let target_without_filter = app.capture_paste_target();
    app.modals.help_mut().unwrap().filter_active = true;
    assert_eq!(
        app.current_paste_modal_tag(),
        super::PasteModalTag::HelpFilter
    );
    assert!(
        !app.matches_paste_target(&target_without_filter),
        "activating Help filter must invalidate paste target captured while filter was inactive"
    );

    let target_with_filter = app.capture_paste_target();
    app.modals.help_mut().unwrap().filter_active = false;
    assert!(
        !app.matches_paste_target(&target_with_filter),
        "deactivating Help filter must invalidate HelpFilter paste target"
    );
}

#[test]
fn composer_accepts_option_symbols_while_preserving_alt_shortcuts() {
    let mut app = multi_root_app();
    app.set_focus(FocusedPane::Composer);

    for ch in ['@', '$', '|', '[', ']', '{', '}', '\\', '~', '£', '€'] {
        assert!(
            app.handle_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT)),
            "Option/Alt+{ch:?} should insert in Composer"
        );
    }
    assert_eq!(app.composer_input(), "@$|[]{}\\~£€");

    for ch in ['2', 'g', 'k', 'c', ' '] {
        assert!(
            !app.handle_key_event(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT)),
            "Alt+{ch:?} must remain unbound in Composer"
        );
    }
    assert_eq!(app.composer_input(), "@$|[]{}\\~£€");

    // Alt+b / Alt+f / Alt+d readline word ops keep exact behavior
    let prev_len = app.composer_input().len();
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT)));
    assert_eq!(app.composer.cursor_position, 0);
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::ALT)));
    assert_eq!(app.composer.cursor_position, prev_len);
    app.composer.cursor_position = 0;
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::ALT)));
    assert!(app.composer_input().is_empty());
}
