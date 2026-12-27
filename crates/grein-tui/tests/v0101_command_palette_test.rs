use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::profiles::BadgeTone;
use grein_core::ThreadKind;
use grein_tui::app::{palette_command_specs, App, AppAction, FocusedPane};
use grein_tui::engine_port::{
    AgentConfigChoice, AgentConfigOption, AgentProviderInfo, HydratedSession, HydratedThread,
    ProfileSummary, ThreadMeta, TuiEngineEvent,
};
use grein_tui::keymap::{BindableAction, KeymapPreset};
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, draw_frame_mut};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn type_str(app: &mut App, text: &str) {
    for ch in text.chars() {
        assert!(app.handle_key_event(key(KeyCode::Char(ch))));
    }
}

fn render_screen(app: &mut App, w: u16, h: u16) -> (String, (u16, u16)) {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    draw_frame_mut(&mut terminal, app).unwrap();
    let cursor = terminal.get_cursor_position().unwrap();
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    (out, (cursor.x, cursor.y))
}

fn sample_profiles() -> Vec<ProfileSummary> {
    vec![
        ProfileSummary {
            name: "default".to_string(),
            badge: None,
            badge_tone: BadgeTone::Info,
            prompt_on_enter: false,
            backend: "host".to_string(),
            mcp_count: 0,
            is_default: true,
            description: Some("Host default".to_string()),
        },
        ProfileSummary {
            name: "prod-ro".to_string(),
            badge: Some("PROD-RO".to_string()),
            badge_tone: BadgeTone::Warning,
            prompt_on_enter: false,
            backend: "podman".to_string(),
            mcp_count: 1,
            is_default: false,
            description: Some("Read-only prod".to_string()),
        },
        ProfileSummary {
            name: "prod-rw".to_string(),
            badge: Some("PROD-RW".to_string()),
            badge_tone: BadgeTone::Error,
            prompt_on_enter: true,
            backend: "podman".to_string(),
            mcp_count: 2,
            is_default: false,
            description: Some("Guarded write prod".to_string()),
        },
    ]
}

fn sample_providers() -> Vec<AgentProviderInfo> {
    vec![
        AgentProviderInfo {
            id: "agy".to_string(),
            plugin_id: "agent.agy".to_string(),
            display_name: "Antigravity".to_string(),
            kind: "agy".to_string(),
            available: true,
            executable: Some("/usr/bin/agy".to_string()),
            is_default: true,
            install_hint: None,
        },
        AgentProviderInfo {
            id: "claude".to_string(),
            plugin_id: "agent.claude".to_string(),
            display_name: "Claude Code".to_string(),
            kind: "claude".to_string(),
            available: true,
            executable: Some("/usr/bin/claude".to_string()),
            is_default: false,
            install_hint: None,
        },
    ]
}

fn make_root_meta(id: &str, profile: &str, ws: Option<&str>, prompt_on_enter: bool) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        parent_thread_id: None,
        kind: ThreadKind::Group,
        custom_name: Some(id.to_string()),
        workspace_root: ws.map(str::to_string),
        cwd: ws.map(str::to_string),
        profile_id: Some(profile.to_string()),
        profile_prompt_on_enter: prompt_on_enter,
        ..ThreadMeta::default()
    }
}

fn make_child_meta(id: &str, parent: &str, ws: Option<&str>) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        parent_thread_id: Some(parent.to_string()),
        kind: ThreadKind::Agent,
        workspace_root: ws.map(str::to_string),
        cwd: ws.map(str::to_string),
        ..ThreadMeta::default()
    }
}

fn build_app_with_profiles_and_options() -> App {
    let mut app = App::new();
    app.set_profiles(sample_profiles());
    app.set_agent_providers(sample_providers());
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "root-def-a".to_string(),
                    title: "Repo A".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a1".to_string(),
                    title: "Agent 1".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "root-ro-b".to_string(),
                    title: "Repo B RO".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a-ro-b".to_string(),
                    title: "Agent RO B".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "root-ro-a".to_string(),
                    title: "Repo A RO".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a-ro-a".to_string(),
                    title: "Agent RO A".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "root-rw-a".to_string(),
                    title: "Repo A RW".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a-rw-a".to_string(),
                    title: "Agent RW A".to_string(),
                    ..HydratedThread::default()
                },
            ],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![
                make_root_meta("root-def-a", "default", Some("/repos/a"), false),
                make_child_meta("a1", "root-def-a", Some("/repos/a")),
                make_root_meta("root-ro-b", "prod-ro", Some("/repos/b"), false),
                make_child_meta("a-ro-b", "root-ro-b", Some("/repos/b")),
                make_root_meta("root-ro-a", "prod-ro", Some("/repos/a"), false),
                make_child_meta("a-ro-a", "root-ro-a", Some("/repos/a")),
                make_root_meta("root-rw-a", "prod-rw", Some("/repos/a"), true),
                make_child_meta("a-rw-a", "root-rw-a", Some("/repos/a")),
            ],
        },
    );
    app.thread_store.thread_config_options.insert(
        "a1".to_string(),
        vec![
            AgentConfigOption {
                id: "model".to_string(),
                name: "Model".to_string(),
                category: Some("model".to_string()),
                current_value: "opus".to_string(),
                options: vec![
                    AgentConfigChoice {
                        value: "opus".to_string(),
                        name: "Opus".to_string(),
                        description: None,
                    },
                    AgentConfigChoice {
                        value: "sonnet".to_string(),
                        name: "Sonnet".to_string(),
                        description: None,
                    },
                ],
            },
            AgentConfigOption {
                id: "mode".to_string(),
                name: "Mode".to_string(),
                category: Some("mode".to_string()),
                current_value: "code".to_string(),
                options: vec![
                    AgentConfigChoice {
                        value: "code".to_string(),
                        name: "Code".to_string(),
                        description: None,
                    },
                    AgentConfigChoice {
                        value: "plan".to_string(),
                        name: "Plan".to_string(),
                        description: None,
                    },
                ],
            },
            AgentConfigOption {
                id: "thought_level".to_string(),
                name: "Thinking".to_string(),
                category: Some("thought_level".to_string()),
                current_value: "medium".to_string(),
                options: vec![
                    AgentConfigChoice {
                        value: "low".to_string(),
                        name: "Low".to_string(),
                        description: None,
                    },
                    AgentConfigChoice {
                        value: "high".to_string(),
                        name: "High".to_string(),
                        description: None,
                    },
                ],
            },
        ],
    );
    app
}

#[test]
fn unified_command_registry_covers_all_commands_and_aliases() {
    let specs = palette_command_specs();
    for required in [
        "group",
        "folder",
        "delete",
        "close",
        "profile",
        "profiles",
        "agent",
        "theme",
        "colors",
        "color",
        "settings",
        "setting",
        "worktree",
        "wt",
        "worktrees",
        "prune",
        "reload",
        "clear",
        "cd",
        "new",
        "root",
        "fork",
        "branch",
        "grein",
        "join",
        "merge",
        "rename",
        "term",
        "terminal",
        "copy",
        "zoom",
        "usage",
        "context",
        "help",
        "quit",
        "q",
        "exit",
        "model",
        "mode",
        "thinking",
        "effort",
        "sidebar",
        "keymap",
        "bind",
        "unbind",
        "keybinds",
        "binds",
        "autocomplete",
        "commands",
    ] {
        assert!(
            specs.iter().any(|(name, _)| *name == required),
            "missing command or alias '{required}' in unified registry"
        );
    }
}

#[test]
fn centered_palette_opens_from_write_and_preserves_zoom_and_focus_on_esc() {
    let mut app = build_app_with_profiles_and_options();
    app.ui_prefs
        .keymap
        .bind(BindableAction::CommandPalette, "ctrl+p")
        .unwrap();
    app.ui_prefs.sidebar_hidden = true;
    app.set_focus(FocusedPane::Composer);

    assert!(app.handle_key_event(ctrl('p')));
    assert!(app.is_palette_active());
    assert!(
        app.ui_prefs.sidebar_hidden,
        "palette must not unhide zoomed sidebar"
    );
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    let (screen, cursor) = render_screen(&mut app, 110, 28);
    assert!(screen.contains("Command Palette"), "{screen}");
    assert!(screen.contains(":profile"), "{screen}");
    assert!(
        cursor.0 > 10 && cursor.1 > 3,
        "cursor should sit in centered modal: {cursor:?}"
    );

    type_str(&mut app, "agy");
    let (agy_screen, _) = render_screen(&mut app, 110, 28);
    assert!(agy_screen.contains(":agy"), "{agy_screen}");

    assert!(app.handle_key_event(key(KeyCode::Esc)));
    assert!(!app.is_palette_active());
    assert!(
        app.ui_prefs.sidebar_hidden,
        "Esc must preserve sidebar zoom"
    );
    assert_eq!(app.focused_pane(), FocusedPane::Composer);
}

#[test]
fn palette_fuzzy_matching_live_keybindings_and_enter_execution() {
    let mut app = build_app_with_profiles_and_options();
    app.ui_prefs
        .keymap
        .bind(BindableAction::Help, "f5")
        .unwrap();
    app.set_focus(FocusedPane::Composer);
    app.open_command_palette("zo");
    let (zoom_screen, _) = render_screen(&mut app, 110, 28);
    assert!(zoom_screen.contains(":zoom"), "{zoom_screen}");
    assert!(
        !zoom_screen.contains("Alt+Z"),
        "ToggleZoom Alt+Z default should be removed:\n{zoom_screen}"
    );
    assert!(app.handle_key_event(key(KeyCode::Esc)));

    app.ui_prefs
        .keymap
        .bind(BindableAction::ToggleZoom, "f6")
        .unwrap();
    app.open_command_palette("zo");
    let (zoom_bound_screen, _) = render_screen(&mut app, 110, 28);
    assert!(
        zoom_bound_screen.contains("F6"),
        "expected live ToggleZoom keybind in palette:\n{zoom_bound_screen}"
    );
    assert!(app.handle_key_event(key(KeyCode::Esc)));

    app.open_command_palette("he");
    let (help_screen, _) = render_screen(&mut app, 110, 28);
    assert!(help_screen.contains(":help"), "{help_screen}");
    assert!(
        help_screen.contains("F5"),
        "expected live Help keybind in palette:\n{help_screen}"
    );
    assert!(app.handle_key_event(key(KeyCode::Esc)));

    app.open_command_palette("");

    // Fuzzy query "pf" matches "profile" and Enter executes highlighted suggestion
    type_str(&mut app, "pf");
    let suggs = app.palette_suggestions();
    assert_eq!(suggs.first().map(|(c, _)| c.as_str()), Some("profile"));
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert!(!app.is_palette_active());
    assert!(app.profile_picker().is_some());
    assert!(app.handle_key_event(key(KeyCode::Esc)));

    // Args typed: Enter executes typed command directly
    app.open_command_palette("keymap macos");
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(app.ui_prefs.keymap.preset, KeymapPreset::MacOs);
}

#[test]
fn palette_enter_passes_from_palette_based_on_focused_pane() {
    let mut app = build_app_with_profiles_and_options();
    let ro_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, grein_tui::ui::tree::TreeNode::Thread(t) if t.id == "a-ro-a"))
        .unwrap();
    app.thread_store.tree.select_index(ro_idx);

    // From WRITE (Composer): renames active_thread_id ("a1"), NOT selected tree node ("a-ro-a")
    app.pending_actions.clear();
    app.set_focus(FocusedPane::Composer);
    app.open_command_palette("rename FromWrite");
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::RenameThread {
            thread_id: "a1".to_string(),
            title: "FromWrite".to_string(),
        })
    );

    // From MANAGE (Tree): renames selected tree node ("a-ro-a")
    app.set_focus(FocusedPane::Tree);
    app.open_command_palette("rename FromTree");
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::RenameThread {
            thread_id: "a-ro-a".to_string(),
            title: "FromTree".to_string(),
        })
    );
}

#[test]
fn palette_tab_completes_commands_and_multi_level_arguments() {
    let mut app = build_app_with_profiles_and_options();
    app.set_focus(FocusedPane::Composer);

    let mut tab_complete = |initial: &str, expected: &str| {
        app.open_command_palette(initial);
        assert!(app.handle_key_event(key(KeyCode::Tab)));
        assert_eq!(
            app.modals.palette().unwrap().input.buffer,
            expected,
            "Tab on '{initial}' should produce '{expected}', got '{}'",
            app.modals.palette().unwrap().input.buffer
        );
        app.handle_key_event(key(KeyCode::Esc));
    };

    tab_complete("th", "theme");
    tab_complete("profile d", "profile default");
    tab_complete("profile default d", "profile default default");
    tab_complete("profile switch p", "profile switch prod-ro");
    tab_complete("profile new p", "profile new prod-ro");
    tab_complete("new --profile p", "new --profile prod-ro");
    tab_complete("new -p p", "new -p prod-ro");
    tab_complete("theme cat", "theme catppuccin-mocha");
    tab_complete("agent c", "agent claude");
    tab_complete("bind j", "bind jump_terminal");
    tab_complete("unbind j", "unbind jump_terminal");
    tab_complete("keymap m", "keymap macos");
    tab_complete("sidebar o", "sidebar overflow");
    tab_complete("autocomplete s", "autocomplete status");
    tab_complete("copy c", "copy code");
    tab_complete("reload -", "reload --server");
    tab_complete("term -", "term --root");
    tab_complete("keybinds c", "keybinds custom");
    tab_complete("model s", "model sonnet");
    tab_complete("model --d", "model --default");
    tab_complete("mode p", "mode plan");
    tab_complete("thinking h", "thinking high");
    tab_complete("effort l", "effort low");
}

#[test]
fn composer_colon_command_argument_autocomplete() {
    let mut app = build_app_with_profiles_and_options();
    app.composer.autocomplete_workspace_files =
        vec!["default_config.rs".to_string(), "nordic.txt".to_string()];
    app.set_focus(FocusedPane::Composer);

    // /:profile d + Tab -> /:profile default, then " d" + Tab -> /:profile default default
    for ch in "/:profile d".chars() {
        assert!(app.handle_key_event(key(KeyCode::Char(ch))));
    }
    assert_eq!(
        app.composer
            .composer_completion
            .as_ref()
            .and_then(|c| c.active())
            .map(|s| s.full_text.as_str()),
        Some("default")
    );
    assert!(app.handle_key_event(key(KeyCode::Tab)));
    assert_eq!(app.composer.input_buffer, "/:profile default");

    for ch in " d".chars() {
        assert!(app.handle_key_event(key(KeyCode::Char(ch))));
    }
    assert_eq!(
        app.composer
            .composer_completion
            .as_ref()
            .and_then(|c| c.active())
            .map(|s| s.full_text.as_str()),
        Some("default")
    );
    assert!(app.handle_key_event(key(KeyCode::Tab)));
    assert_eq!(app.composer.input_buffer, "/:profile default default");

    // /:theme n matches only "nord", never workspace "nordic.txt"
    app.composer.input_buffer.clear();
    app.composer.cursor_position = 0;
    for ch in "/:theme n".chars() {
        assert!(app.handle_key_event(key(KeyCode::Char(ch))));
    }
    let theme_matches: Vec<&str> = app
        .composer
        .composer_completion
        .as_ref()
        .map(|c| c.matches.iter().map(|m| m.full_text.as_str()).collect())
        .unwrap_or_default();
    assert_eq!(theme_matches, vec!["nord"]);

    // /:new --profile p -> prod-ro
    app.composer.input_buffer.clear();
    app.composer.cursor_position = 0;
    for ch in "/:new --profile p".chars() {
        assert!(app.handle_key_event(key(KeyCode::Char(ch))));
    }
    assert_eq!(
        app.composer
            .composer_completion
            .as_ref()
            .and_then(|c| c.active())
            .map(|s| s.full_text.as_str()),
        Some("prod-ro")
    );

    // /:wt stays suppressed
    app.composer.input_buffer.clear();
    app.composer.cursor_position = 0;
    for ch in "/:wt f".chars() {
        assert!(app.handle_key_event(key(KeyCode::Char(ch))));
    }
    assert!(app.composer.composer_completion.is_none());
}

#[test]
fn profile_command_and_picker_switch_vs_new_and_no_d_hotkey() {
    let mut app = build_app_with_profiles_and_options();
    app.set_focus(FocusedPane::Composer);

    // Active root is /repos/a; find_existing_root_for_profile("prod-ro") prefers root-ro-a (/repos/a) over root-ro-b (/repos/b)
    assert_eq!(
        app.find_existing_root_for_profile("prod-ro").as_deref(),
        Some("root-ro-a")
    );

    // :profile prod-ro switches to existing root-ro-a -> a-ro-a without CreateRootWithProfile
    app.pending_actions.clear();
    app.execute_sidebar_command("profile prod-ro");
    assert!(app.pending_actions.is_empty());
    assert_eq!(app.active_thread_id(), "a-ro-a");

    // :profile switch prod-rw triggers prompt_on_enter confirmation modal, confirming y switches to a-rw-a
    app.execute_sidebar_command("profile switch prod-rw");
    assert!(app.modals.profile_enter().is_some());
    assert!(app.handle_key_event(key(KeyCode::Char('y'))));
    assert!(app.modals.profile_enter().is_none());
    assert_eq!(app.active_thread_id(), "a-rw-a");

    // :profile new prod-ro explicitly creates a new root even though root-ro-a exists
    app.pending_actions.clear();
    app.execute_sidebar_command("profile new prod-ro");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateRootWithProfile {
            title: None,
            cwd: None,
            profile_id: Some("prod-ro".to_string()),
        })
    );

    // ProfilePickerModal: shows "· open" and updated footer; 'd' is removed; Enter switches; 'n' creates new
    app.set_focus(FocusedPane::Tree);
    app.execute_sidebar_command("profile");
    assert!(app.profile_picker().is_some());
    let (modal_screen, _) = render_screen(&mut app, 110, 28);
    assert!(modal_screen.contains("· open"), "{modal_screen}");
    assert!(
        modal_screen.contains("Enter Switch/New · n New root · Esc/q Close"),
        "{modal_screen}"
    );

    app.pending_actions.clear();
    assert!(app.handle_key_event(key(KeyCode::Char('d'))));
    assert_eq!(app.ui_prefs.default_profile, "default");
    assert!(app.pending_actions.is_empty());

    // Select prod-ro (Up from prod-rw) and press 'n' -> CreateRootWithProfile
    assert!(app.handle_key_event(key(KeyCode::Up)));
    assert!(app.handle_key_event(key(KeyCode::Char('n'))));
    assert!(app.profile_picker().is_none());
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateRootWithProfile {
            title: None,
            cwd: None,
            profile_id: Some("prod-ro".to_string()),
        })
    );
}

#[test]
fn palette_paste_works_from_write_and_manage() {
    let mut app = build_app_with_profiles_and_options();
    app.set_focus(FocusedPane::Composer);
    app.open_command_palette("th");
    assert!(app.handle_paste_event("em\ne\r\n"));
    assert_eq!(app.modals.palette().unwrap().input.buffer, "theme");
}
