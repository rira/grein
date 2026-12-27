use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::profiles::BadgeTone;
use grein_core::ThreadKind;
use grein_tui::app::{ActiveModal, App, AppAction, FocusedPane, SidebarView};
use grein_tui::engine_port::{
    AgentConfigChoice, AgentConfigOption, AgentProviderInfo, AgentSessionListResult,
    AgentSessionSummary, HydratedSession, HydratedThread, ProfileSummary, ThreadMeta,
    TuiEngineEvent, WorktreeEntry,
};
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, draw_frame_mut};
use grein_tui::theme::SettingsModalTab;
use grein_tui::{LaunchMenuAction, LaunchMenuOptions, LaunchMenuProfileOption, LaunchMenuState};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn mouse_left(column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn mouse_scroll(up: bool, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: if up {
            MouseEventKind::ScrollUp
        } else {
            MouseEventKind::ScrollDown
        },
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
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

fn find_text_pos(screen: &str, needle: &str) -> (u16, u16) {
    for (row, line) in screen.lines().enumerate() {
        if let Some(byte_idx) = line.find(needle) {
            let col = line[..byte_idx].chars().count() as u16;
            return (col, row as u16);
        }
    }
    panic!("text {needle:?} not found in screen:\n{screen}");
}

fn find_text_pos_min_row(screen: &str, needle: &str, min_row: u16) -> (u16, u16) {
    for (row, line) in screen.lines().enumerate() {
        if (row as u16) < min_row {
            continue;
        }
        if let Some(byte_idx) = line.find(needle) {
            let col = line[..byte_idx].chars().count() as u16;
            return (col, row as u16);
        }
    }
    panic!("text {needle:?} (row >= {min_row}) not found in screen:\n{screen}");
}

fn build_rich_app() -> App {
    let mut app = App::new();
    app.set_profiles(vec![
        ProfileSummary {
            name: "default".to_string(),
            backend: "host".to_string(),
            is_default: true,
            ..ProfileSummary::default()
        },
        ProfileSummary {
            name: "prod-ro".to_string(),
            badge: Some("PROD-RO".to_string()),
            badge_tone: BadgeTone::Warning,
            backend: "podman".to_string(),
            mcp_count: 1,
            ..ProfileSummary::default()
        },
        ProfileSummary {
            name: "sandbox".to_string(),
            badge: Some("SBX".to_string()),
            badge_tone: BadgeTone::Accent,
            backend: "podman".to_string(),
            mcp_count: 2,
            ..ProfileSummary::default()
        },
    ]);
    app.set_agent_providers(vec![
        AgentProviderInfo {
            id: "agy".to_string(),
            plugin_id: "p.agy".to_string(),
            display_name: "Antigravity".to_string(),
            kind: "agy".to_string(),
            available: true,
            executable: Some("/usr/bin/agy".to_string()),
            is_default: true,
            install_hint: None,
        },
        AgentProviderInfo {
            id: "claude".to_string(),
            plugin_id: "p.claude".to_string(),
            display_name: "Claude Code".to_string(),
            kind: "claude".to_string(),
            available: true,
            executable: Some("/usr/bin/claude".to_string()),
            is_default: false,
            install_hint: None,
        },
        AgentProviderInfo {
            id: "codex".to_string(),
            plugin_id: "p.codex".to_string(),
            display_name: "Codex".to_string(),
            kind: "codex".to_string(),
            available: true,
            executable: Some("/usr/bin/codex".to_string()),
            is_default: false,
            install_hint: None,
        },
    ]);
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "a1".to_string(),
                    title: "Alpha Thread".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a2".to_string(),
                    title: "Beta Thread".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "s1".to_string(),
                    title: "Shell One".to_string(),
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
                    cwd: Some("/repos/alpha".to_string()),
                    agent_provider: Some("agy".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "a2".to_string(),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repos/beta".to_string()),
                    agent_provider: Some("claude".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "s1".to_string(),
                    kind: ThreadKind::Terminal,
                    cwd: Some("/repos/alpha".to_string()),
                    ..ThreadMeta::default()
                },
            ],
        },
    );
    app.thread_store.thread_config_options.insert(
        "a1".to_string(),
        vec![AgentConfigOption {
            id: "model".to_string(),
            name: "Model".to_string(),
            category: Some("model".to_string()),
            current_value: "opus".to_string(),
            options: (0..15)
                .map(|i| AgentConfigChoice {
                    value: format!("model-{i:02}"),
                    name: format!("Model {i:02}"),
                    description: None,
                })
                .collect(),
        }],
    );
    app.worktree_panel.worktrees = vec![
        WorktreeEntry {
            repo_root: "/repos/alpha".to_string(),
            repo_name: "alpha".to_string(),
            path: "/repos/alpha".to_string(),
            branch: Some("main".to_string()),
            is_primary: true,
            ..WorktreeEntry::default()
        },
        WorktreeEntry {
            repo_root: "/repos/alpha".to_string(),
            repo_name: "alpha".to_string(),
            path: "/repos/alpha-feat".to_string(),
            branch: Some("feat/auth".to_string()),
            ..WorktreeEntry::default()
        },
        WorktreeEntry {
            repo_root: "/repos/beta".to_string(),
            repo_name: "beta".to_string(),
            path: "/repos/beta".to_string(),
            branch: Some("develop".to_string()),
            is_primary: true,
            ..WorktreeEntry::default()
        },
    ];
    app.pending_actions.clear();
    app
}

#[test]
fn session_picker_releases_ctrl_a_for_cursor_home_and_updates_hints() {
    let mut app = build_rich_app();
    app.open_session_picker("", false);
    app.apply_agent_sessions_listed(
        "a1",
        AgentSessionListResult {
            supported: true,
            provider_id: Some("agy".to_string()),
            sessions: vec![
                AgentSessionSummary {
                    session_id: "s-local".to_string(),
                    cwd: Some("/repos/alpha".to_string()),
                    title: Some("Local Task".to_string()),
                    updated_at: None,
                },
                AgentSessionSummary {
                    session_id: "s-other".to_string(),
                    cwd: Some("/repos/elsewhere".to_string()),
                    title: Some("Remote Task".to_string()),
                    updated_at: None,
                },
            ],
        },
    );
    assert!(app.session_picker().unwrap().only_this_dir);

    type_str(&mut app, "task");
    assert_eq!(app.session_picker().unwrap().cursor, 4);

    // Ctrl+A must move cursor to start, NOT toggle only_this_dir
    app.handle_key_event(ctrl('a'));
    assert!(
        app.session_picker().unwrap().only_this_dir,
        "Ctrl+A must no longer hijack scope toggle"
    );
    assert_eq!(app.session_picker().unwrap().cursor, 0);

    // Tab still toggles scope
    app.handle_key_event(key(KeyCode::Tab));
    assert!(!app.session_picker().unwrap().only_this_dir);

    let screen = render_screen(&mut app, 110, 26);
    assert!(
        !screen.contains("Ctrl+A"),
        "hint must not advertise Ctrl+A:\n{screen}"
    );
    assert!(screen.contains("Tab"), "{screen}");
}

#[test]
fn palette_backspace_on_empty_and_help_enter_do_not_accidentally_close() {
    let mut app = build_rich_app();

    app.open_command_palette("");
    app.handle_key_event(key(KeyCode::Backspace));
    assert!(
        app.is_palette_active(),
        "Backspace on empty palette must not close the modal"
    );
    app.handle_key_event(key(KeyCode::Esc));
    assert!(!app.is_palette_active());

    app.submit_composer_prompt("/:help");
    assert!(app.is_help_active());
    app.handle_key_event(key(KeyCode::Enter));
    assert!(
        app.is_help_active(),
        "bare Enter on Help modal (filter inactive) must not close Help"
    );
    app.handle_key_event(key(KeyCode::Char('q')));
    assert!(!app.is_help_active());
}

#[test]
fn uniform_ctrl_n_ctrl_p_pgup_pgdn_across_list_modals_and_wt_autocomplete() {
    let mut app = build_rich_app();

    // 1. Palette: Ctrl+N/P and PgUp/PgDn
    app.open_command_palette("");
    app.handle_key_event(key(KeyCode::PageDown));
    assert!(app.modals.palette().unwrap().match_idx > 0);
    app.handle_key_event(key(KeyCode::PageUp));
    assert_eq!(app.modals.palette().unwrap().match_idx, 0);
    app.handle_key_event(key(KeyCode::Esc));

    // 2. ProfilePicker: Ctrl+N/P and PgUp/PgDn
    app.open_profile_picker(None);
    assert_eq!(app.profile_picker().unwrap().selected_idx, 0);
    app.handle_key_event(ctrl('n'));
    assert_eq!(app.profile_picker().unwrap().selected_idx, 1);
    app.handle_key_event(ctrl('p'));
    assert_eq!(app.profile_picker().unwrap().selected_idx, 0);
    app.handle_key_event(key(KeyCode::PageDown));
    assert_eq!(app.profile_picker().unwrap().selected_idx, 2);
    app.handle_key_event(key(KeyCode::PageUp));
    assert_eq!(app.profile_picker().unwrap().selected_idx, 0);
    app.handle_key_event(key(KeyCode::Esc));

    // 3. AgentPicker: Ctrl+N/P and PgUp/PgDn
    app.open_agent_picker();
    assert_eq!(app.agent_picker().unwrap().selected_idx, 0);
    app.handle_key_event(ctrl('n'));
    assert_eq!(app.agent_picker().unwrap().selected_idx, 1);
    app.handle_key_event(ctrl('p'));
    assert_eq!(app.agent_picker().unwrap().selected_idx, 0);
    app.handle_key_event(key(KeyCode::PageDown));
    assert_eq!(app.agent_picker().unwrap().selected_idx, 2);
    app.handle_key_event(key(KeyCode::PageUp));
    assert_eq!(app.agent_picker().unwrap().selected_idx, 0);
    app.handle_key_event(key(KeyCode::Esc));

    // 4. ConfigPicker: Ctrl+N/P and PgUp/PgDn
    assert!(app.open_config_picker_from_options("a1", "model"));
    assert_eq!(app.config_picker().unwrap().selected_index, 0);
    app.handle_key_event(ctrl('n'));
    assert_eq!(app.config_picker().unwrap().selected_index, 1);
    app.handle_key_event(ctrl('p'));
    assert_eq!(app.config_picker().unwrap().selected_index, 0);
    app.handle_key_event(key(KeyCode::PageDown));
    assert_eq!(app.config_picker().unwrap().selected_index, 10);
    app.handle_key_event(key(KeyCode::PageUp));
    assert_eq!(app.config_picker().unwrap().selected_index, 0);
    app.handle_key_event(key(KeyCode::Esc));

    // 5. PinSlotPicker: Ctrl+N/P and PgUp/PgDn
    app.set_focus(FocusedPane::Tree);
    app.thread_store.tree.select_index(1);
    app.handle_key_event(key(KeyCode::Char('p')));
    assert_eq!(app.top_modal(), Some(ActiveModal::PinSlotPicker));
    assert_eq!(app.pin_slot_picker().unwrap().selected_index, 0);
    app.handle_key_event(ctrl('n'));
    assert_eq!(app.pin_slot_picker().unwrap().selected_index, 1);
    app.handle_key_event(ctrl('p'));
    assert_eq!(app.pin_slot_picker().unwrap().selected_index, 0);
    app.handle_key_event(key(KeyCode::PageDown));
    assert_eq!(app.pin_slot_picker().unwrap().selected_index, 1);
    app.handle_key_event(key(KeyCode::PageUp));
    assert_eq!(app.pin_slot_picker().unwrap().selected_index, 0);
    app.handle_key_event(key(KeyCode::Esc));

    // 6. /:wt autocomplete: Ctrl+N/P navigation
    app.set_focus(FocusedPane::Composer);
    type_str(&mut app, "/:wt ");
    assert!(app.worktree_panel.worktree_autocomplete_open);
    assert_eq!(app.worktree_panel.worktree_autocomplete_idx, 0);
    app.handle_key_event(ctrl('n'));
    assert_eq!(app.worktree_panel.worktree_autocomplete_idx, 1);
    app.handle_key_event(ctrl('p'));
    assert_eq!(app.worktree_panel.worktree_autocomplete_idx, 0);
}

#[test]
fn single_line_input_edits_consistently_across_help_settings_worktree_search_and_rename() {
    let mut app = build_rich_app();

    // 1. Help filter
    app.submit_composer_prompt("/:help");
    app.handle_key_event(key(KeyCode::Char('/')));
    type_str(&mut app, "foo bar baz");
    app.handle_key_event(ctrl('w'));
    assert_eq!(app.modals.help().unwrap().filter_input.buffer, "foo bar ");
    app.handle_key_event(key(KeyCode::Home));
    app.handle_key_event(key(KeyCode::Right));
    app.handle_key_event(key(KeyCode::Delete));
    assert_eq!(app.modals.help().unwrap().filter_input.buffer, "fo bar ");
    app.handle_key_event(ctrl('e'));
    app.handle_key_event(key(KeyCode::Left));
    app.handle_key_event(key(KeyCode::Left));
    app.handle_key_event(ctrl('k'));
    assert_eq!(app.modals.help().unwrap().filter_input.buffer, "fo ba");
    app.handle_key_event(ctrl('a'));
    app.handle_key_event(key(KeyCode::Char('X')));
    assert_eq!(app.modals.help().unwrap().filter_input.buffer, "Xfo ba");
    app.handle_key_event(ctrl('u'));
    assert_eq!(app.modals.help().unwrap().filter_input.buffer, "fo ba");
    app.handle_key_event(ctrl('e'));
    app.handle_key_event(ctrl('u'));
    assert_eq!(app.modals.help().unwrap().filter_input.buffer, "");
    app.handle_key_event(key(KeyCode::Esc));
    app.handle_key_event(key(KeyCode::Esc));

    // 2. Settings color input
    app.open_theme_picker_on_tab(SettingsModalTab::Colors);
    app.handle_key_event(key(KeyCode::Char('e')));
    app.handle_key_event(ctrl('u'));
    type_str(&mut app, "#112233");
    app.handle_key_event(ctrl('a'));
    app.handle_key_event(key(KeyCode::Delete));
    app.handle_key_event(key(KeyCode::Right));
    app.handle_key_event(key(KeyCode::Right));
    app.handle_key_event(ctrl('k'));
    assert_eq!(
        app.theme_picker().and_then(|p| p.color_input.as_deref()),
        Some("11")
    );
    app.handle_key_event(key(KeyCode::Esc));
    app.handle_key_event(key(KeyCode::Esc));

    // 3. Worktree filter
    app.set_focus(FocusedPane::Tree);
    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Worktrees);
    app.handle_key_event(key(KeyCode::Char('/')));
    type_str(&mut app, "alpha feat");
    app.handle_key_event(ctrl('w'));
    assert_eq!(app.worktree_panel.worktree_filter_query, "alpha ");
    app.handle_key_event(key(KeyCode::Home));
    app.handle_key_event(key(KeyCode::Delete));
    assert_eq!(app.worktree_panel.worktree_filter_query, "lpha ");
    app.handle_key_event(ctrl('e'));
    app.handle_key_event(key(KeyCode::Left));
    app.handle_key_event(ctrl('k'));
    assert_eq!(app.worktree_panel.worktree_filter_query, "lpha");
    app.handle_key_event(key(KeyCode::Esc));
    app.handle_key_event(key(KeyCode::Tab));

    // 4. Transcript search
    app.handle_key_event(key(KeyCode::Char('/')));
    type_str(&mut app, "one two");
    app.handle_key_event(ctrl('w'));
    assert_eq!(app.interaction.transcript_search.query, "one ");
    app.handle_key_event(ctrl('a'));
    app.handle_key_event(key(KeyCode::Delete));
    assert_eq!(app.interaction.transcript_search.query, "ne ");
    app.handle_key_event(key(KeyCode::End));
    app.handle_key_event(key(KeyCode::Left));
    app.handle_key_event(ctrl('k'));
    assert_eq!(app.interaction.transcript_search.query, "ne");
    app.handle_key_event(key(KeyCode::Esc));

    // 5. Rename prompt Ctrl+K + focus restore from Composer
    app.set_focus(FocusedPane::Composer);
    app.execute_sidebar_command("rename");
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    assert!(app.interaction.rename_prompt.is_some());
    type_str(&mut app, "abc def");
    app.handle_key_event(ctrl('a'));
    app.handle_key_event(key(KeyCode::Right));
    app.handle_key_event(key(KeyCode::Right));
    app.handle_key_event(ctrl('k'));
    assert_eq!(app.interaction.rename_prompt.as_ref().unwrap().buffer, "ab");
    app.handle_key_event(key(KeyCode::Esc));
    assert!(app.interaction.rename_prompt.is_none());
    assert_eq!(
        app.focused_pane(),
        FocusedPane::Composer,
        "cancelling :rename initiated from Composer must restore Composer focus"
    );

    // Confirming :rename also restores prior focus
    app.set_focus(FocusedPane::Composer);
    app.execute_sidebar_command("rename");
    type_str(&mut app, "Renamed");
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.interaction.rename_prompt.is_none());
    assert_eq!(
        app.focused_pane(),
        FocusedPane::Composer,
        "confirming :rename initiated from Composer must restore Composer focus"
    );
}

#[test]
fn manage_grein_and_worktrees_share_home_end_and_consistent_navigation() {
    let mut app = build_rich_app();
    app.set_focus(FocusedPane::Tree);

    // Grein Home/End
    app.thread_store.tree.select_index(1);
    app.handle_key_event(key(KeyCode::Home));
    assert_eq!(app.thread_store.tree.selected_index(), Some(0));
    app.handle_key_event(key(KeyCode::End));
    assert_eq!(
        app.thread_store.tree.selected_index(),
        Some(app.thread_store.tree.nodes.len() - 1)
    );

    // Worktrees Home/End + Ctrl+N/P
    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Worktrees);
    let max_wt = app.visible_worktree_rows().len() - 1;
    app.handle_key_event(key(KeyCode::End));
    assert_eq!(app.worktree_panel.worktree_selected_idx, max_wt);
    app.handle_key_event(key(KeyCode::Home));
    assert_eq!(app.worktree_panel.worktree_selected_idx, 0);
    app.handle_key_event(ctrl('n'));
    assert_eq!(app.worktree_panel.worktree_selected_idx, 1);
    app.handle_key_event(ctrl('p'));
    assert_eq!(app.worktree_panel.worktree_selected_idx, 0);
}

#[test]
fn modal_mouse_scroll_click_select_activate_and_outside_dismiss_across_all_modals() {
    let mut app = build_rich_app();

    // 1. Palette mouse: scroll, click unselected -> select, click selected -> run, click outside -> dismiss
    app.open_command_palette("");
    let screen = render_screen(&mut app, 100, 30);
    let (cx, cy) = find_text_pos(&screen, ":profile");
    let row0_idx = app.modals.palette().unwrap().match_idx;
    assert_eq!(row0_idx, 0);
    app.handle_mouse_event(mouse_scroll(false, cx, cy));
    assert_eq!(app.modals.palette().unwrap().match_idx, 1);
    app.handle_mouse_event(mouse_scroll(true, cx, cy));
    assert_eq!(app.modals.palette().unwrap().match_idx, 0);
    // Click outside popup_area (0,0) dismisses
    app.handle_mouse_event(mouse_left(0, 0));
    assert!(!app.is_palette_active());

    // Click unselected palette item selects it; clicking again executes it
    app.open_command_palette("prof");
    let screen = render_screen(&mut app, 100, 30);
    let entries = app.palette_entries();
    assert!(entries.len() >= 2, "expected >=2 entries for 'prof'");
    let second_cmd = format!(":{}", entries[1].name);
    let (sx, sy) = find_text_pos(&screen, &second_cmd);
    app.handle_mouse_event(mouse_left(sx, sy));
    assert!(app.is_palette_active());
    assert_eq!(app.modals.palette().unwrap().match_idx, 1);
    app.handle_mouse_event(mouse_left(0, 0));
    assert!(!app.is_palette_active());

    // 2. ProfilePicker mouse
    app.open_profile_picker(None);
    let screen = render_screen(&mut app, 100, 28);
    let (px, py) = find_text_pos(&screen, "prod-ro");
    app.handle_mouse_event(mouse_left(px, py));
    assert_eq!(app.profile_picker().unwrap().selected_idx, 1);
    app.handle_mouse_event(mouse_scroll(false, px, py));
    assert_eq!(app.profile_picker().unwrap().selected_idx, 2);
    app.handle_mouse_event(mouse_left(0, 0));
    assert!(app.profile_picker().is_none());

    // 3. AgentPicker mouse
    app.open_agent_picker();
    let screen = render_screen(&mut app, 100, 28);
    let (ax, ay) = find_text_pos(&screen, "Claude Code");
    app.handle_mouse_event(mouse_left(ax, ay));
    assert_eq!(app.agent_picker().unwrap().selected_idx, 1);
    app.pending_actions.clear();
    app.handle_mouse_event(mouse_left(ax, ay));
    assert!(app.agent_picker().is_none());
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::CreateAgentThread { agent_provider: Some(p), .. } if p == "claude")));

    // 4. ConfigPicker mouse
    assert!(app.open_config_picker_from_options("a1", "model"));
    let screen = render_screen(&mut app, 100, 28);
    let (mx, my) = find_text_pos(&screen, "Model 02");
    app.handle_mouse_event(mouse_left(mx, my));
    assert_eq!(app.config_picker().unwrap().selected_index, 2);
    app.pending_actions.clear();
    app.handle_mouse_event(mouse_left(mx, my));
    assert!(app.config_picker().is_none());
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::SetAgentConfig { value, .. } if value == "model-02")));

    // 5. SessionPicker mouse (click item & click outside)
    app.open_session_picker("", false);
    app.apply_agent_sessions_listed(
        "a1",
        AgentSessionListResult {
            supported: true,
            provider_id: Some("agy".to_string()),
            sessions: vec![
                AgentSessionSummary {
                    session_id: "s-1".to_string(),
                    cwd: Some("/repos/alpha".to_string()),
                    title: Some("First Session".to_string()),
                    updated_at: None,
                },
                AgentSessionSummary {
                    session_id: "s-2".to_string(),
                    cwd: Some("/repos/alpha".to_string()),
                    title: Some("Second Session".to_string()),
                    updated_at: None,
                },
            ],
        },
    );
    let screen = render_screen(&mut app, 110, 28);
    let (sx, sy) = find_text_pos(&screen, "Second Session");
    app.handle_mouse_event(mouse_left(sx, sy));
    assert_eq!(app.session_picker().unwrap().selected_idx, 1);
    app.pending_actions.clear();
    app.handle_mouse_event(mouse_left(sx, sy));
    assert!(app.session_picker().is_none());
    assert!(app.pending_actions.iter().any(
        |a| matches!(a, AppAction::ResumeAgentSession { session_id, .. } if session_id == "s-2")
    ));

    // 6. QuickSwitcher mouse
    app.open_quick_switcher();
    let screen = render_screen(&mut app, 100, 28);
    let (qx, qy) = find_text_pos_min_row(&screen, "Beta Thread", 6);
    app.handle_mouse_event(mouse_left(qx, qy));
    assert_eq!(app.quick_switcher().unwrap().selected_idx, 1);
    app.handle_mouse_event(mouse_left(0, 0));
    assert!(app.quick_switcher().is_none());

    // 7. PinSlotPicker mouse & card polish (Stage, 📌 #1..#4, ▌ )
    app.set_focus(FocusedPane::Tree);
    app.thread_store.tree.select_index(1);
    app.handle_key_event(key(KeyCode::Char('p')));
    assert_eq!(app.top_modal(), Some(ActiveModal::PinSlotPicker));
    let screen = render_screen(&mut app, 100, 28);
    assert!(
        screen.contains("📌") && screen.contains("#1 Left"),
        "{screen}"
    );
    assert!(screen.contains("#2 Right"), "{screen}");
    assert!(screen.contains("Stage"), "{screen}");
    assert!(screen.contains("▌ "), "{screen}");
    let (p2x, p2y) = find_text_pos(&screen, "#2 Right");
    app.handle_mouse_event(mouse_left(p2x, p2y));
    assert_eq!(app.pin_slot_picker().unwrap().selected_index, 1);
    app.handle_mouse_event(mouse_left(p2x, p2y));
    assert!(app.pin_slot_picker().is_none());
    assert!(app.split.is_split());

    // 8. Help modal click outside dismisses
    app.submit_composer_prompt("/:help");
    let _ = render_screen(&mut app, 100, 28);
    assert!(app.is_help_active());
    app.handle_mouse_event(mouse_left(0, 0));
    assert!(!app.is_help_active());

    // 9. Settings modal click outside dismisses and scroll works
    app.open_theme_picker_on_tab(SettingsModalTab::Themes);
    let _ = render_screen(&mut app, 100, 28);
    assert!(app.theme_picker().is_some());
    app.handle_mouse_event(mouse_scroll(false, 50, 14));
    assert_eq!(app.theme_picker().unwrap().selected_idx, 1);
    app.handle_mouse_event(mouse_left(0, 0));
    assert!(app.theme_picker().is_none());

    // 9. LaunchMenu keys & mouse
    let mut lm = LaunchMenuState::new(LaunchMenuOptions {
        server_running: false,
        initial_sandbox: false,
        initial_start_in_agent: false,
        initial_profile: None,
        profiles: vec![
            LaunchMenuProfileOption::builtin_default(),
            LaunchMenuProfileOption {
                name: "dev".to_string(),
                backend: "podman".to_string(),
                ..LaunchMenuProfileOption::default()
            },
        ],
        ..LaunchMenuOptions::default()
    });
    assert_eq!(lm.handle_key(ctrl('n')), LaunchMenuAction::Continue);
    assert_eq!(lm.focus_row, 1);
    assert_eq!(lm.handle_key(ctrl('p')), LaunchMenuAction::Continue);
    assert_eq!(lm.focus_row, 0);
    assert_eq!(
        lm.handle_key(key(KeyCode::PageDown)),
        LaunchMenuAction::Continue
    );
    assert_eq!(lm.focus_row, lm.row_count() - 1);
    assert_eq!(
        lm.handle_key(key(KeyCode::PageUp)),
        LaunchMenuAction::Continue
    );
    assert_eq!(lm.focus_row, 0);

    let area = ratatui::layout::Rect::new(0, 0, 90, 24);
    assert_eq!(
        lm.handle_mouse(mouse_scroll(false, 45, 12), area),
        LaunchMenuAction::Continue
    );
    assert_eq!(lm.focus_row, 1);
    assert_eq!(
        lm.handle_mouse(mouse_left(0, 0), area),
        LaunchMenuAction::Cancel
    );
}

#[test]
fn single_line_paste_inserts_at_cursor_across_inputs() {
    let mut app = build_rich_app();

    // Help filter mid-buffer paste
    app.submit_composer_prompt("/:help");
    app.handle_key_event(key(KeyCode::Char('/')));
    type_str(&mut app, "ac");
    app.handle_key_event(key(KeyCode::Left));
    assert!(app.handle_paste_event("b\n"));
    assert_eq!(app.modals.help().unwrap().filter_input.buffer, "abc");
    app.handle_key_event(key(KeyCode::Esc));
    app.handle_key_event(key(KeyCode::Esc));

    // Settings color input mid-buffer paste
    app.open_theme_picker_on_tab(SettingsModalTab::Colors);
    app.handle_key_event(key(KeyCode::Char('e')));
    app.handle_key_event(ctrl('u'));
    type_str(&mut app, "#13");
    app.handle_key_event(key(KeyCode::Left));
    assert!(app.handle_paste_event("22\n"));
    assert_eq!(
        app.theme_picker().and_then(|p| p.color_input.as_deref()),
        Some("#1223")
    );
    app.handle_key_event(key(KeyCode::Esc));
    app.handle_key_event(key(KeyCode::Esc));

    // Worktree filter mid-buffer paste
    app.set_focus(FocusedPane::Tree);
    app.handle_key_event(key(KeyCode::Tab));
    app.handle_key_event(key(KeyCode::Char('/')));
    type_str(&mut app, "ac");
    app.handle_key_event(key(KeyCode::Left));
    assert!(app.handle_paste_event("b\r\n"));
    assert_eq!(app.worktree_panel.worktree_filter_query, "abc");
    app.handle_key_event(key(KeyCode::Esc));
    app.handle_key_event(key(KeyCode::Tab));

    // Transcript search mid-buffer paste
    app.handle_key_event(key(KeyCode::Char('/')));
    type_str(&mut app, "ac");
    app.handle_key_event(key(KeyCode::Left));
    assert!(app.handle_paste_event("b\n"));
    assert_eq!(app.interaction.transcript_search.query, "abc");
    app.handle_key_event(key(KeyCode::Esc));
}
