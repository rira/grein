use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[test]
fn paste_multibyte_utf8_and_file_uri_do_not_panic() {
    let mut app = App::new();
    app.set_focus(FocusedPane::Composer);
    assert!(app.handle_paste_event("🦀🦀"));
    assert_eq!(app.composer_input(), "🦀🦀");

    app.composer.input_buffer.clear();
    app.composer.cursor_position = 0;
    assert!(app.handle_paste_event("file://🦀🦀🦀"));
    assert_eq!(app.composer_input(), "file://🦀🦀🦀");
}

#[test]
fn palette_empty_enter_executes_first_entry_and_write_rename_opens_inline_rename() {
    let mut app = App::new();
    app.set_focus(FocusedPane::Composer);
    app.thread_store.threads = vec![ThreadItem {
        id: "trunk".to_string(),
        title: "Root".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    }];
    app.thread_store.active_thread_id = "trunk".to_string();

    app.open_command_palette("");
    assert_eq!(app.modals.palette().unwrap().match_idx, 0);
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    assert!(!app.is_palette_active());
    assert!(app.agent_picker().is_some());
    app.modals.active = None;

    app.open_command_palette("rename");
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
    assert_eq!(
        app.interaction
            .rename_prompt
            .as_ref()
            .map(|p| p.thread_id.as_str()),
        Some("trunk")
    );
}

#[test]
fn composer_provider_colon_command_and_quit_confirm_and_registry_parity() {
    let mut app = App::new();
    app.set_agent_providers(vec![crate::engine_port::AgentProviderInfo {
        id: "claude".to_string(),
        plugin_id: "claude".to_string(),
        display_name: "Claude".to_string(),
        kind: "acp".to_string(),
        available: true,
        executable: Some("claude".to_string()),
        is_default: true,
        install_hint: None,
    }]);
    app.submit_composer_prompt("/:claude build feature");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateAgentThread {
            title: Some("build feature".to_string()),
            cwd: None,
            parent_thread_id: None,
            agent_provider: Some("claude".to_string()),
        })
    );

    app.thread_store
        .thread_statuses
        .insert("trunk".to_string(), "streaming".to_string());
    for cmd in ["/quit", "/q", "/exit"] {
        app.modals.clear_quit_confirm();
        app.should_quit = false;
        assert!(app.execute_slash_command(cmd, false));
        assert!(!app.should_quit(), "{cmd} should prompt when busy");
        assert!(
            app.modals.quit_confirm().is_some(),
            "{cmd} must open quit confirm"
        );
    }

    let names = super::palette_command_specs();
    for expected in ["?", "zsh", "sh", "shell", "bash"] {
        assert!(
            names.iter().any(|(n, _)| *n == expected),
            "missing command alias {expected}"
        );
    }

    assert!(app.execute_slash_command("/bind bogus_action", false));
    let notice = app.interaction.status_notice.as_deref().unwrap_or("");
    for action in crate::keymap::BindableAction::all() {
        assert!(
            notice.contains(action.as_str()),
            "bind usage missing {}: {notice}",
            action.as_str()
        );
    }
}

#[test]
fn cross_profile_navigation_and_worktree_switch_respect_prompt_on_enter() {
    let mut app = App::new();
    app.set_profiles(vec![
        crate::engine_port::ProfileSummary {
            name: "default".to_string(),
            is_default: true,
            ..Default::default()
        },
        crate::engine_port::ProfileSummary {
            name: "prod".to_string(),
            prompt_on_enter: true,
            ..Default::default()
        },
    ]);
    app.thread_store.threads = vec![
        ThreadItem {
            id: "r1".to_string(),
            title: "Default".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "r2".to_string(),
            title: "Prod".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "t2".to_string(),
            title: "Prod Term".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
    ];
    app.thread_store.thread_meta.insert(
        "r1".to_string(),
        crate::engine_port::ThreadMeta {
            thread_id: "r1".to_string(),
            kind: grein_core::ThreadKind::Agent,
            profile_id: Some("default".to_string()),
            ..Default::default()
        },
    );
    app.thread_store.thread_meta.insert(
        "r2".to_string(),
        crate::engine_port::ThreadMeta {
            thread_id: "r2".to_string(),
            kind: grein_core::ThreadKind::Agent,
            profile_id: Some("prod".to_string()),
            profile_prompt_on_enter: true,
            ..Default::default()
        },
    );
    app.thread_store.thread_meta.insert(
        "t2".to_string(),
        crate::engine_port::ThreadMeta {
            thread_id: "t2".to_string(),
            parent_thread_id: Some("r2".to_string()),
            kind: grein_core::ThreadKind::Terminal,
            profile_id: Some("prod".to_string()),
            profile_prompt_on_enter: true,
            ..Default::default()
        },
    );
    crate::runner::rebuild_tree_nodes(&mut app);
    app.thread_store.active_thread_id = "r1".to_string();
    app.set_focus(FocusedPane::Tree);

    let r2_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, crate::ui::tree::TreeNode::Thread(t) if t.id == "r2"))
        .unwrap();
    app.thread_store.tree.select_index(r2_idx);
    app.execute_bindable_action(crate::keymap::BindableAction::JumpTerminal);
    assert!(app.modals.profile_enter().is_some());
    assert_eq!(app.active_thread_id(), "r1");

    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)));
    assert_eq!(app.active_thread_id(), "t2");
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Switched to profile 'prod'")
    );

    app.switch_thread("r1");
    app.set_focus(FocusedPane::Tree);
    app.thread_store.tree.select_index(r2_idx);
    app.toggle_worktrees_sidebar_view();
    assert!(app.modals.profile_enter().is_some());
    assert_eq!(app.active_thread_id(), "r1");
    app.modals.clear_profile_enter();

    assert!(!app.apply_activated_thread_focus("deleted-thread", true));
}

#[test]
fn paste_keys_ctrl_alt_super_work_across_all_input_surfaces() {
    use std::sync::Arc;
    struct FixedClip(&'static str);
    impl crate::clipboard::ClipboardPort for FixedClip {
        fn copy(&self, _text: &str) -> Result<String, String> {
            Ok("fixed".to_string())
        }
        fn read_clipboard(&self) -> Result<String, String> {
            Ok(self.0.to_string())
        }
        fn read_primary(&self) -> Result<String, String> {
            Ok(String::new())
        }
    }

    let paste_keys = [
        KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL),
        KeyEvent::new(KeyCode::Char('v'), KeyModifiers::ALT),
        KeyEvent::new(KeyCode::Char('v'), KeyModifiers::SUPER),
    ];

    for pk in paste_keys {
        let mut app =
            App::with_services(TuiServices::default().with_clipboard(Arc::new(FixedClip("th"))));
        app.open_command_palette("");
        assert!(app.handle_key_event(pk));
        assert_eq!(app.modals.palette().unwrap().input.buffer, "th");

        let mut app = App::with_services(
            TuiServices::default().with_clipboard(Arc::new(FixedClip("MyTitle"))),
        );
        app.set_focus(FocusedPane::Tree);
        app.begin_inline_rename();
        assert!(app.handle_key_event(pk));
        assert_eq!(
            app.interaction
                .rename_prompt
                .as_ref()
                .map(|r| r.buffer.as_str()),
            Some("MyTitle")
        );

        let mut app = App::with_services(
            TuiServices::default().with_clipboard(Arc::new(FixedClip("needle"))),
        );
        app.set_focus(FocusedPane::Tree);
        app.handle_key_event(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        assert!(app.handle_key_event(pk));
        assert_eq!(app.interaction.transcript_search.query, "needle");

        let mut app =
            App::with_services(TuiServices::default().with_clipboard(Arc::new(FixedClip("feat"))));
        app.set_focus(FocusedPane::Tree);
        app.worktree_panel.sidebar_view = SidebarView::Worktrees;
        app.worktree_panel.worktree_filter_active = true;
        assert!(app.handle_key_event(pk));
        assert_eq!(app.worktree_panel.worktree_filter_query, "feat");

        let mut app = App::with_services(
            TuiServices::default().with_clipboard(Arc::new(FixedClip("#112233"))),
        );
        app.open_theme_picker_on_tab(crate::theme::SettingsModalTab::Colors);
        if let Some(picker) = app.modals.settings_mut() {
            picker.color_input = Some(String::new());
        }
        assert!(app.handle_key_event(pk));
        assert_eq!(
            app.theme_picker().and_then(|p| p.color_input.as_deref()),
            Some("#112233")
        );
    }
}

#[test]
fn keymap_command_unifies_with_settings_and_preserves_custom_binds() {
    let mut app = App::new();
    app.submit_composer_prompt("/:bind help f5");
    app.submit_composer_prompt("/:keymap macos");
    assert_eq!(app.ui_prefs.keymap_profile.as_deref(), Some("macos"));
    assert_eq!(
        app.ui_prefs.keymap.preset,
        crate::keymap::KeymapPreset::MacOs
    );
    assert_eq!(
        app.ui_prefs
            .keymap
            .display_for(crate::keymap::BindableAction::Help),
        "F5"
    );
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::SaveKeymapProfile { profile: Some(p) } if p == "macos")));

    app.pending_actions.clear();
    app.submit_composer_prompt("/:keymap auto");
    assert_eq!(app.ui_prefs.keymap_profile, None);
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::SaveKeymapProfile { profile: None })));
}
