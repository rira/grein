use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::ThreadKind;
use grein_tui::app::render_cache::StatusNoticeKind;
use grein_tui::app::{
    ActiveModal, App, AppAction, FocusedPane, PendingWorktreeDelete, ThreadItem, TuiServices,
    UnreadBadge,
};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, HydratedTurn, PermissionDecisionPayload,
    PermissionDecisionScope, PermissionOption, ThreadMeta, TuiEngineEvent, WorktreeEntry,
};
use grein_tui::runner::{
    apply_engine_event, apply_hydrated_session, draw_frame_mut, handle_daemon_disconnected,
    handle_daemon_reconnected,
};
use grein_tui::split::{SlotAssignment, SlotId, SplitLayout};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn type_str(app: &mut App, text: &str) {
    for ch in text.chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }
}

fn render_screen(app: &mut App, w: u16, h: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    draw_frame_mut(&mut terminal, app).unwrap();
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

fn seed_two_threads_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-main".to_string(),
            threads: vec![
                HydratedThread {
                    id: "t-main".to_string(),
                    title: "Main Thread".to_string(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    turns: vec![HydratedTurn {
                        id: "turn-1".to_string(),
                        role: "user".to_string(),
                        content: "hello".to_string(),
                    }],
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t-bg".to_string(),
                    title: "Background Fix".to_string(),
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    turns: Vec::new(),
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
                    thread_id: "t-main".to_string(),
                    kind: ThreadKind::Agent,
                    profile_id: Some("default".to_string()),
                    git_branch: Some("main".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t-bg".to_string(),
                    parent_thread_id: Some("t-main".to_string()),
                    kind: ThreadKind::Agent,
                    profile_id: Some("prod".to_string()),
                    git_branch: Some("feat/safety".to_string()),
                    ..ThreadMeta::default()
                },
            ],
        },
    );
    app.pending_actions.clear();
    app
}

#[test]
fn permission_non_stealing_on_background_and_draft_plus_context_header_and_human_kinds() {
    let mut app = seed_two_threads_app();
    app.set_focus(FocusedPane::Composer);

    // 1. Background permission does not steal modal; marks Attention badge and typed StatusNotice.
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PermissionRequested {
            request_id: "perm-bg".to_string(),
            description: "Run cargo test".to_string(),
            thread_id: Some("t-bg".to_string()),
            tool_name: Some("run_command".to_string()),
            options: vec![
                PermissionOption {
                    option_id: "o1".to_string(),
                    name: "Approve once".to_string(),
                    kind: "allow_once".to_string(),
                },
                PermissionOption {
                    option_id: "o2".to_string(),
                    name: "Approve in thread".to_string(),
                    kind: "allow_thread".to_string(),
                },
                PermissionOption {
                    option_id: "o3".to_string(),
                    name: "Reject once".to_string(),
                    kind: "reject_once".to_string(),
                },
                PermissionOption {
                    option_id: "o4".to_string(),
                    name: "Reject always".to_string(),
                    kind: "reject_always".to_string(),
                },
            ],
        },
    );
    assert!(app.active_permission().is_none());
    assert_eq!(
        app.effective_unread_badge("t-bg"),
        Some(UnreadBadge::Attention)
    );
    assert_eq!(
        app.status_notice().map(|n| n.kind),
        Some(StatusNoticeKind::Warning)
    );

    // User can keep typing without stealing keystrokes.
    type_str(&mut app, "still typing");
    assert_eq!(app.composer_input(), "still typing");

    // 2. Permission on active thread while typing a non-empty draft also defers non-stealingly.
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PermissionRequested {
            request_id: "perm-fg".to_string(),
            description: "Edit src/main.rs".to_string(),
            thread_id: Some("t-main".to_string()),
            tool_name: Some("write_file".to_string()),
            options: Vec::new(),
        },
    );
    assert!(app.active_permission().is_none());
    type_str(&mut app, " more");
    assert_eq!(app.composer_input(), "still typing more");

    // Clearing the draft surfaces the deferred active-thread permission cleanly.
    app.handle_key_event(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert!(app.composer_input().is_empty());
    assert_eq!(
        app.active_permission().map(|p| p.request_id.as_str()),
        Some("perm-fg")
    );

    // Deferring perm-fg with Esc and switching to t-bg surfaces perm-bg.
    app.handle_key_event(key(KeyCode::Esc));
    assert!(app.active_permission().is_none());
    app.switch_thread("t-bg");
    assert_eq!(
        app.active_permission().map(|p| p.request_id.as_str()),
        Some("perm-bg")
    );

    // Render modal: context header + humanized kinds + Esc Defer footer hint.
    let screen = render_screen(&mut app, 100, 26);
    assert!(
        screen.contains("Thread: Background Fix · Profile: prod · Branch: feat/safety"),
        "{screen}"
    );
    assert!(screen.contains("Tool: run_command"), "{screen}");
    assert!(screen.contains("Allow once"), "{screen}");
    assert!(screen.contains("Allow in thread"), "{screen}");
    assert!(screen.contains("Deny once"), "{screen}");
    assert!(screen.contains("Deny always"), "{screen}");
    assert!(
        screen.contains("[y] Allow once · [a] Always · [t] Thread · [n] Deny · [Esc] Defer"),
        "{screen}"
    );

    // 400ms grace window ignores 'n' before expiry, succeeds after deterministic expiry.
    app.handle_key_event(key(KeyCode::Char('n')));
    assert!(app.active_permission().is_some());
    assert!(app.pending_actions.is_empty());

    app.expire_active_permission_grace_for_test();
    app.handle_key_event(key(KeyCode::Char('n')));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResolvePermissionDecision(
            PermissionDecisionPayload::with_option(
                "perm-bg",
                false,
                Some("o3".to_string()),
                Some(PermissionDecisionScope::Once),
            )
        ))
    );
    assert!(app.active_permission().is_none());
}

#[test]
fn destructive_confirmations_cover_delete_close_clear_prune_dirty_worktree_and_detach() {
    let mut app = seed_two_threads_app();
    app.thread_store.threads.push(ThreadItem {
        id: "t-grand".to_string(),
        title: "Grandchild".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });
    app.thread_store.thread_meta.insert(
        "t-grand".to_string(),
        ThreadMeta {
            thread_id: "t-grand".to_string(),
            parent_thread_id: Some("t-bg".to_string()),
            kind: ThreadKind::Agent,
            ..ThreadMeta::default()
        },
    );
    app.thread_store.threads.push(ThreadItem {
        id: "g-root".to_string(),
        title: "Workspace Group".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });
    app.thread_store.thread_meta.insert(
        "g-root".to_string(),
        ThreadMeta {
            thread_id: "g-root".to_string(),
            parent_thread_id: None,
            kind: ThreadKind::Group,
            ..ThreadMeta::default()
        },
    );
    app.thread_store.threads.push(ThreadItem {
        id: "g-child-1".to_string(),
        title: "Group Child 1".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });
    app.thread_store.thread_meta.insert(
        "g-child-1".to_string(),
        ThreadMeta {
            thread_id: "g-child-1".to_string(),
            parent_thread_id: Some("g-root".to_string()),
            kind: ThreadKind::Agent,
            ..ThreadMeta::default()
        },
    );

    // 1. :delete / :close route through PendingThreadDelete with dynamic descendant counts.
    app.submit_composer_prompt("/:delete t-bg");
    assert_eq!(app.top_modal(), Some(ActiveModal::ThreadDelete));
    assert!(app.pending_actions.is_empty());
    let child_modal = render_screen(&mut app, 90, 24);
    assert!(child_modal.contains("1 child context(s)"), "{child_modal}");
    assert!(child_modal.contains("reparented"), "{child_modal}");
    app.handle_key_event(key(KeyCode::Esc));
    assert_eq!(app.top_modal(), None);

    app.submit_composer_prompt("/:close g-root");
    assert_eq!(app.top_modal(), Some(ActiveModal::ThreadDelete));
    let root_modal = render_screen(&mut app, 90, 24);
    assert!(
        root_modal.contains("1 descendant context(s)"),
        "{root_modal}"
    );
    assert!(root_modal.contains("deleted"), "{root_modal}");
    app.handle_key_event(key(KeyCode::Char('y')));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::DeleteThread("g-root".to_string()))
    );

    // 2. /:clear with non-empty transcript routes through PendingActionConfirm with turn count.
    app.switch_thread("t-main");
    app.submit_composer_prompt("/:clear");
    assert_eq!(app.top_modal(), Some(ActiveModal::ActionConfirm));
    assert!(app.pending_actions.is_empty());
    let clear_screen = render_screen(&mut app, 90, 24);
    assert!(clear_screen.contains("1 turn(s)"), "{clear_screen}");
    app.handle_key_event(key(KeyCode::Char('y')));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResetThreadSession {
            thread_id: "t-main".to_string(),
        })
    );

    // 3. :prune with tracked worktrees routes through PendingActionConfirm with counts.
    app.worktree_panel.worktrees = vec![
        WorktreeEntry {
            repo_root: "/repo".to_string(),
            repo_name: "repo".to_string(),
            path: "/repo".to_string(),
            branch: Some("main".to_string()),
            is_primary: true,
            dirty_count: 0,
            ..WorktreeEntry::default()
        },
        WorktreeEntry {
            repo_root: "/repo".to_string(),
            repo_name: "repo".to_string(),
            path: "/repo-wt".to_string(),
            branch: Some("feat".to_string()),
            is_primary: false,
            dirty_count: 2,
            ..WorktreeEntry::default()
        },
    ];
    app.execute_sidebar_command(":prune");
    assert_eq!(app.top_modal(), Some(ActiveModal::ActionConfirm));
    assert!(app.pending_actions.is_empty());
    let prune_screen = render_screen(&mut app, 90, 24);
    assert!(
        prune_screen.contains("2 tracked worktree(s)"),
        "{prune_screen}"
    );
    assert!(prune_screen.contains("2 dirty"), "{prune_screen}");
    app.handle_key_event(key(KeyCode::Char('y')));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::PruneWorktrees)
    );

    // 4. Dirty worktree confirmation displays dirty count & attached thread count.
    app.modals.set_worktree_delete(PendingWorktreeDelete {
        path: "/repo-wt".to_string(),
        label: "feat".to_string(),
        dirty_count: 4,
        attached_count: 2,
        force: true,
    });
    let wt_screen = render_screen(&mut app, 90, 24);
    assert!(wt_screen.contains("Dirty (4 files)!"), "{wt_screen}");
    assert!(wt_screen.contains("2 attached thread(s)"), "{wt_screen}");
    app.modals.clear_worktree_delete();

    // 5. Daemon-attached quit keeps instant detach and sets clear notice.
    let mut attached = App::with_services(TuiServices::default().with_attached_to_daemon(true));
    attached.request_quit_with_confirm();
    assert!(attached.should_quit());
    assert!(attached.modals.quit_confirm().is_none());
    assert_eq!(
        attached.interaction.status_notice.as_deref(),
        Some("Detached from background server — sessions continue running")
    );
}

#[test]
fn bang_popup_enter_applies_highlighted_candidate_and_executes() {
    let mut app = seed_two_threads_app();
    app.set_focus(FocusedPane::Composer);
    app.composer.autocomplete_recent_prompts = vec![
        "!cargo check".to_string(),
        "!cargo test --locked".to_string(),
    ];

    type_str(&mut app, "!cargo");
    let cands = app.slash_popup_candidates();
    assert!(cands.len() >= 2, "{cands:?}");
    assert_eq!(cands[0].command, "!cargo check");
    assert_eq!(cands[1].command, "!cargo test --locked");

    app.handle_key_event(key(KeyCode::Down));
    assert_eq!(app.selected_slash_popup_index(cands.len()), 1);

    app.pending_actions.clear();
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.composer_input().is_empty());
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::RunShell {
            thread_id: "t-main".to_string(),
            command: "cargo test --locked".to_string(),
        })
    );
}

#[test]
fn reconnect_preserves_split_prunes_deleted_threads_and_blocks_disconnected_submits() {
    let mut app = seed_two_threads_app();
    app.thread_store.threads.push(ThreadItem {
        id: "t-gone".to_string(),
        title: "Soon Deleted".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });
    app.split
        .pin_with_assignment(
            "t-bg",
            SlotAssignment {
                layout: SplitLayout::TwoEqual,
                pin_slot: 1,
                stage_slot: 0,
            },
        )
        .unwrap();
    app.split
        .pin_with_assignment(
            "t-gone",
            SlotAssignment {
                layout: SplitLayout::ThreeLeftOneRightTwo,
                pin_slot: 2,
                stage_slot: 0,
            },
        )
        .unwrap();
    app.split.focus_slot(SlotId::Slot2);

    // 1. Disconnected state activates animation, sets reason notice, and blocks SendPrompt/RunShell.
    handle_daemon_disconnected(&mut app, "eof".to_string());
    assert!(app.has_active_animation());
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Background server disconnected (eof) — reconnecting...")
    );

    app.set_focus(FocusedPane::Composer);
    type_str(&mut app, "unsent prompt");
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(app.composer_input(), "unsent prompt");
    assert!(app.pending_actions.is_empty());
    assert_eq!(
        app.status_notice().map(|n| n.kind),
        Some(StatusNoticeKind::Error)
    );

    app.composer.input_buffer = "!ls -la".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(app.composer_input(), "!ls -la");
    assert!(app.pending_actions.is_empty());
    assert_eq!(
        app.status_notice().map(|n| n.kind),
        Some(StatusNoticeKind::Error)
    );

    // 2. Reconnect + hydration preserves split layout/pins/focus and prunes deleted threads.
    handle_daemon_reconnected(&mut app);
    assert!(!app.has_active_animation());
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::HydrateSession)
    );

    let session = HydratedSession {
        active_thread_id: "t-main".to_string(),
        threads: vec![
            HydratedThread {
                id: "t-main".to_string(),
                title: "Main Thread".to_string(),
                custom_name: None,
                agent_provider: Some("agy".to_string()),
                turns: Vec::new(),
                ..HydratedThread::default()
            },
            HydratedThread {
                id: "t-bg".to_string(),
                title: "Background Fix".to_string(),
                custom_name: None,
                agent_provider: Some("agy".to_string()),
                turns: Vec::new(),
                ..HydratedThread::default()
            },
        ],
    };
    apply_hydrated_session(&mut app, &session);
    assert_eq!(app.split.pinned, vec!["t-bg".to_string()]);
    assert_eq!(app.split.layout, SplitLayout::TwoEqual);
    assert_eq!(app.split.stage_slot, 0);
    assert_eq!(app.split.focused_pane, SlotId::Slot2);
}

#[test]
fn permissions_command_in_registry_palette_slash_popup_and_help_discovery() {
    use grein_tui::app::palette_command_specs;
    use grein_tui::render::fuzzy_match_positions;

    assert!(palette_command_specs()
        .iter()
        .any(|(cmd, desc)| *cmd == "permissions" && !desc.is_empty()));

    let mut app = seed_two_threads_app();
    app.set_focus(FocusedPane::Composer);
    type_str(&mut app, "/:perm");
    let slash_cands = app.slash_popup_candidates();
    assert!(
        slash_cands.iter().any(|c| c.command == "/:permissions"),
        "expected /:permissions in slash popup, got: {slash_cands:?}"
    );
    app.handle_key_event(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));

    // Command Palette search finds :permissions and executes it
    app.open_command_palette("");
    type_str(&mut app, "permissions");
    let entries = app.palette_entries();
    assert!(
        entries.iter().any(|e| e.name == "permissions"),
        "expected permissions in palette, got: {entries:?}"
    );
    app.handle_key_event(key(KeyCode::Enter));
    assert_eq!(app.top_modal(), None);
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("No deferred permissions")
    );

    // Help discovery finds permissions when filtering
    assert!(app.execute_slash_command("/help", false));
    type_str(&mut app, "/permissions");
    let help_screen = render_screen(&mut app, 110, 30);
    assert!(
        help_screen.contains("1/"),
        "Help filter should match permissions:\n{help_screen}"
    );
    let _ = fuzzy_match_positions;
}

#[test]
fn thread_deleted_auto_switch_promotes_deferred_permissions_and_updates_split_focus() {
    let mut app = seed_two_threads_app();
    app.split
        .pin_with_assignment(
            "t-bg",
            SlotAssignment {
                layout: SplitLayout::TwoEqual,
                pin_slot: 0,
                stage_slot: 1,
            },
        )
        .unwrap();
    app.split.active_stage = Some("t-main".to_string());
    app.split.focus_slot(SlotId::Slot2);

    apply_engine_event(
        &mut app,
        TuiEngineEvent::PermissionRequested {
            request_id: "perm-bg".to_string(),
            description: "Run tests".to_string(),
            thread_id: Some("t-bg".to_string()),
            tool_name: Some("bash".to_string()),
            options: vec![PermissionOption {
                option_id: "o-deny".to_string(),
                name: "Reject".to_string(),
                kind: "deny".to_string(),
            }],
        },
    );
    assert!(app.active_permission().is_none());

    // Delete active stage thread -> auto-switches to pinned t-bg and promotes perm-bg
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: "t-main".to_string(),
            next_active_thread_id: "t-bg".to_string(),
        },
    );
    assert_eq!(app.thread_store.active_thread_id, "t-bg");
    assert_eq!(
        app.active_permission().map(|p| p.request_id.as_str()),
        Some("perm-bg")
    );
    let modal_screen = render_screen(&mut app, 90, 22);
    assert!(modal_screen.contains("Reject (Deny)"), "{modal_screen}");

    // Also verify reconnect split pruning points focused_pane to pinned fallback slot
    let mut split_app = seed_two_threads_app();
    split_app
        .split
        .pin_with_assignment(
            "t-bg",
            SlotAssignment {
                layout: SplitLayout::TwoEqual,
                pin_slot: 0,
                stage_slot: 1,
            },
        )
        .unwrap();
    split_app.split.active_stage = Some("t-main".to_string());
    split_app.split.focus_slot(SlotId::Slot2);
    split_app.thread_store.active_thread_id = "t-main".to_string();
    apply_hydrated_session(
        &mut split_app,
        &HydratedSession {
            active_thread_id: "t-bg".to_string(),
            threads: vec![HydratedThread {
                id: "t-bg".to_string(),
                title: "Background Fix".to_string(),
                custom_name: None,
                agent_provider: Some("agy".to_string()),
                turns: Vec::new(),
                ..HydratedThread::default()
            }],
        },
    );
    assert_eq!(split_app.thread_store.active_thread_id, "t-bg");
    assert_eq!(split_app.split.focused_pane, SlotId::Slot1);
}

#[test]
fn disconnect_sanitizes_reason_and_timeout_stops_spinner_and_reconnecting_badge() {
    let mut app = App::new();

    handle_daemon_disconnected(&mut app, "line1\n\t\x07line2\r\n".to_string());
    assert_eq!(app.daemon_disconnected.as_deref(), Some("line1 line2"));
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Background server disconnected (line1 line2) — reconnecting...")
    );
    assert!(app.has_active_animation());
    let reconnecting_screen = render_screen(&mut app, 110, 20);
    assert!(
        reconnecting_screen.contains(" disconnected · reconnecting "),
        "{reconnecting_screen}"
    );

    handle_daemon_disconnected(&mut app, "  \n\x00\t ".to_string());
    assert_eq!(app.daemon_disconnected.as_deref(), Some("connection lost"));

    handle_daemon_disconnected(
        &mut app,
        "reconnect timed out — /:reload to retry".to_string(),
    );
    assert!(!app.has_active_animation());
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Background server disconnected (reconnect timed out — /:reload to retry)")
    );
    let timeout_screen = render_screen(&mut app, 110, 20);
    assert!(
        timeout_screen.contains(" disconnected "),
        "{timeout_screen}"
    );
    assert!(!timeout_screen.contains("reconnecting"), "{timeout_screen}");
}

#[test]
fn confirm_delete_thread_uses_display_title_for_custom_names() {
    let mut app = seed_two_threads_app();
    if let Some(t) = app.thread_store.threads.iter_mut().find(|t| t.id == "t-bg") {
        t.custom_name = Some("Custom Label".to_string());
    }
    app.submit_composer_prompt("/:delete t-bg");
    let modal = app.modals.thread_delete().expect("delete modal");
    assert_eq!(modal.title, "[Custom Label] Background Fix");
}
