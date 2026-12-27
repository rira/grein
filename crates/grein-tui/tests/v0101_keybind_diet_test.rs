use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::ThreadKind;
use grein_tui::app::{App, AppAction, FocusedPane, SidebarView};
use grein_tui::engine_port::{
    AgentProviderInfo, HydratedSession, HydratedThread, PtyScreenSnapshot, ThreadMeta,
    TuiEngineEvent, WorktreeEntry,
};
use grein_tui::keymap::{BindableAction, KeyChord, Keymap, KeymapPreset};
use grein_tui::render::render_app_mut;
use grein_tui::runner::{apply_engine_event, apply_hydrated_session};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn alt(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT)
}

fn shift_char(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::SHIFT)
}

fn ctrl_shift_p() -> KeyEvent {
    KeyEvent::new(
        KeyCode::Char('p'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    )
}

fn make_meta(id: &str, parent: Option<&str>, kind: ThreadKind, cwd: Option<&str>) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        parent_thread_id: parent.map(str::to_string),
        kind,
        cwd: cwd.map(str::to_string),
        ..ThreadMeta::default()
    }
}

fn render_screen(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| render_app_mut(f, app)).unwrap();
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

fn build_diet_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "r1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "r1".to_string(),
                    title: "Root One".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "c1".to_string(),
                    title: "Child One".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t1".to_string(),
                    title: "Shell One".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "r2".to_string(),
                    title: "Root Two".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "g1".to_string(),
                    title: "Group One".to_string(),
                    ..HydratedThread::default()
                },
            ],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![
                make_meta("r1", None, ThreadKind::Agent, Some("/repos/a")),
                make_meta("c1", Some("r1"), ThreadKind::Agent, Some("/repos/a")),
                make_meta("t1", Some("r1"), ThreadKind::Terminal, Some("/repos/a")),
                make_meta("r2", None, ThreadKind::Agent, Some("/repos/b")),
                make_meta("g1", None, ThreadKind::Group, None),
            ],
        },
    );
    app.worktree_panel.worktrees = vec![WorktreeEntry {
        path: "/repos/a-wt".to_string(),
        repo_root: "/repos/a".to_string(),
        repo_name: "a".to_string(),
        branch: Some("feat/diet".to_string()),
        head_short: Some("abc1234".to_string()),
        is_primary: false,
        is_detached: false,
        is_grein_managed: true,
        dirty_count: 0,
        added_lines: 0,
        deleted_lines: 0,
        attached_thread_ids: Vec::new(),
    }];
    app.set_agent_providers(vec![
        AgentProviderInfo {
            id: "alpha".to_string(),
            plugin_id: "alpha".to_string(),
            display_name: "Alpha".to_string(),
            kind: "acp".to_string(),
            available: true,
            executable: Some("alpha".to_string()),
            is_default: true,
            install_hint: None,
        },
        AgentProviderInfo {
            id: "beta".to_string(),
            plugin_id: "beta".to_string(),
            display_name: "Beta".to_string(),
            kind: "acp".to_string(),
            available: true,
            executable: Some("beta".to_string()),
            is_default: false,
            install_hint: None,
        },
    ]);
    app
}

#[test]
fn alt_globals_and_alt_digits_no_longer_intercept_by_default() {
    let km = Keymap::default();
    for action in [
        BindableAction::ToggleZoom,
        BindableAction::ScrollUp,
        BindableAction::ScrollDown,
        BindableAction::PrevSibling,
        BindableAction::NextSibling,
    ] {
        assert!(
            km.chords_for(action).is_empty(),
            "{action:?} must be unbound by default"
        );
    }
    assert_eq!(
        km.chords_for(BindableAction::CommandPalette),
        &[
            KeyChord::new(
                KeyCode::Char('p'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT
            ),
            KeyChord::new(KeyCode::Char('p'), KeyModifiers::ALT),
        ]
    );
    assert!(!KeymapPreset::Standard.status_notice().contains("Alt+"));

    let mut app = build_diet_app();
    app.transcript_viewport_mut("r1").set_max_scroll(100);
    app.transcript_viewport_mut("r1").scroll_to_bottom();

    // WRITE Composer: Alt+Z/K/J/H/L and Alt+1..9 do not trigger zoom, scroll, sibling switch, or root jump
    app.set_focus(FocusedPane::Composer);
    for ch in ['z', 'k', 'j', 'h', 'l'] {
        assert!(
            !app.handle_key_event(alt(ch)),
            "Alt+{ch} must not intercept in Composer"
        );
    }
    for digit in '1'..='9' {
        assert!(
            !app.handle_key_event(alt(digit)),
            "Alt+{digit} must not intercept in Composer"
        );
    }
    assert!(!app.ui_prefs.sidebar_hidden);
    assert_eq!(app.active_thread_id(), "r1");
    assert_eq!(app.transcript_viewport("r1").scroll_offset(), 100);
    assert!(app.composer_input().is_empty());

    // Composer readline Alt+B/F/D still work cleanly
    app.composer.input_buffer = "hello world".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();
    assert!(app.handle_key_event(alt('b')));
    assert_eq!(app.composer.cursor_position, 6);
    assert!(app.handle_key_event(alt('d')));
    assert_eq!(app.composer.input_buffer, "hello ");

    // WRITE Terminal: Alt+Z/K/J/H/L and Alt+1..9 pass through to PtyWrite rather than intercepting
    app.switch_thread("t1");
    app.thread_store
        .pty_screens
        .insert("t1".to_string(), PtyScreenSnapshot::default());
    app.pending_actions.clear();
    assert!(app.handle_key_event(alt('z')));
    assert!(!app.ui_prefs.sidebar_hidden);
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::PtyWrite {
            thread_id: "t1".to_string(),
            bytes: b"\x1bz".to_vec(),
        })
    );
    assert!(app.handle_key_event(alt('2')));
    assert_eq!(app.active_thread_id(), "t1");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::PtyWrite {
            thread_id: "t1".to_string(),
            bytes: b"\x1b2".to_vec(),
        })
    );

    // MANAGE: Alt+1..9 and Alt+Z/K/J/H/L do not intercept
    app.switch_thread("r1");
    app.set_focus(FocusedPane::Tree);
    assert!(app.handle_key_event(alt('2')));
    assert_eq!(app.active_thread_id(), "r1");
    assert!(app.handle_key_event(alt('z')));
    assert!(!app.ui_prefs.sidebar_hidden);
}

#[test]
fn retired_manage_keys_and_agent_picker_d_do_not_trigger_legacy_actions() {
    let mut app = build_diet_app();
    app.set_focus(FocusedPane::Tree);
    app.pending_actions.clear();
    app.interaction.status_notice = None;
    app.interaction.last_copied_text = None;

    // Retired/unbound MANAGE keys in Grein view: A, b, n (no active search), S, y, P
    for ev in [
        shift_char('A'),
        shift_char('P'),
        key(KeyCode::Char('b')),
        key(KeyCode::Char('n')),
        shift_char('S'),
        key(KeyCode::Char('y')),
    ] {
        assert!(app.handle_key_event(ev));
        assert!(
            app.pending_actions.is_empty(),
            "retired {ev:?} queued action"
        );
        assert!(
            app.agent_picker().is_none(),
            "retired {ev:?} opened agent_picker"
        );
        assert!(
            app.profile_picker().is_none(),
            "retired {ev:?} opened profile_picker"
        );
        assert_eq!(
            app.interaction.status_notice, None,
            "retired {ev:?} set status_notice"
        );
        assert_eq!(
            app.interaction.last_copied_text, None,
            "retired {ev:?} copied text"
        );
    }

    // Retired Worktrees keys: S, w, y; and 'p' opens Command Palette instead of pruning
    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Worktrees);
    app.pending_actions.clear();
    app.worktree_panel.worktree_selected_idx = 1;
    for ev in [
        shift_char('S'),
        key(KeyCode::Char('w')),
        key(KeyCode::Char('y')),
    ] {
        assert!(app.handle_key_event(ev));
        assert!(
            app.pending_actions.is_empty(),
            "retired WT {ev:?} queued action"
        );
        assert_eq!(app.interaction.last_copied_text, None);
    }

    // AgentPickerModal: 'd'/'D' no longer changes default, and footer omits 'd Default'
    app.open_agent_picker();
    let picker_screen = render_screen(&mut app, 110, 30);
    assert!(
        picker_screen.contains("↑/↓/j/k Select · Enter New sibling · s Switch · Esc/q Close"),
        "{picker_screen}"
    );
    assert!(!picker_screen.contains("d Default"), "{picker_screen}");
    app.handle_key_event(key(KeyCode::Char('j'))); // Beta
    app.handle_key_event(key(KeyCode::Char('d')));
    app.handle_key_event(shift_char('D'));
    assert!(app.ui_prefs.agent_providers[0].is_default);
    assert!(!app.ui_prefs.agent_providers[1].is_default);
    assert!(app.pending_actions.is_empty());
}

#[test]
fn ctrl_shift_p_and_ctrl_g_p_open_command_palette_from_write_and_manage() {
    let mut app = build_diet_app();

    // 1. From WRITE Composer: Ctrl+Shift+P opens centered Command Palette without stealing focus
    app.set_focus(FocusedPane::Composer);
    assert!(app.handle_key_event(ctrl_shift_p()));
    assert!(app.is_palette_active());
    assert_eq!(app.focused_pane(), FocusedPane::Composer);
    app.handle_key_event(key(KeyCode::Esc));
    assert!(!app.is_palette_active());
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // 2. From WRITE Terminal: Ctrl+Shift+P opens Command Palette (does not send to PTY)
    app.switch_thread("t1");
    app.set_focus(FocusedPane::Terminal);
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);
    app.pending_actions.clear();
    assert!(app.handle_key_event(ctrl_shift_p()));
    assert!(app.is_palette_active());
    assert!(app.pending_actions.is_empty());
    app.handle_key_event(key(KeyCode::Esc));

    // 3. Ctrl+G : from WRITE opens Command Palette in Grein view
    app.switch_thread("r1");
    app.set_focus(FocusedPane::Composer);
    assert_eq!(app.focused_pane(), FocusedPane::Composer);
    assert!(app.handle_key_event(ctrl('g')));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    assert!(app.handle_key_event(key(KeyCode::Char(':'))));
    assert!(app.is_palette_active());
    assert!(app.pending_actions.is_empty());
    app.handle_key_event(key(KeyCode::Esc));

    // 4. Ctrl+G p (plain 'p' in Worktrees view) opens Command Palette instead of pruning
    app.handle_key_event(key(KeyCode::Tab));
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Worktrees);
    app.pending_actions.clear();
    assert!(app.handle_key_event(key(KeyCode::Char('p'))));
    assert!(app.is_palette_active());
    assert!(app.pending_actions.is_empty());
    app.handle_key_event(key(KeyCode::Esc));

    // 5. Ctrl+Shift+P in MANAGE opens Command Palette; even if CommandPalette is rebound to 'none',
    // Ctrl+Shift+P never falls into manual Ctrl+P sibling stepping
    assert!(app.handle_key_event(key(KeyCode::Tab)));
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Grein);
    assert!(app.handle_key_event(ctrl_shift_p()));
    assert!(app.is_palette_active());
    app.handle_key_event(key(KeyCode::Esc));

    app.ui_prefs
        .keymap
        .bind(BindableAction::CommandPalette, "none")
        .unwrap();
    app.switch_thread("c1");
    app.set_focus(FocusedPane::Tree);
    assert!(app.handle_key_event(ctrl_shift_p()));
    assert!(!app.is_palette_active());
    assert_eq!(app.active_thread_id(), "c1");
}

#[test]
fn custom_bind_can_rebind_dieted_actions_and_help_modal_fits_110x30() {
    let mut app = build_diet_app();
    app.submit_composer_prompt("/:bind toggle_zoom alt+z");
    app.submit_composer_prompt("/:bind scroll_up alt+k");
    app.submit_composer_prompt("/:bind scroll_down alt+j");
    app.submit_composer_prompt("/:bind prev_sibling alt+h");
    app.submit_composer_prompt("/:bind next_sibling alt+l");

    app.transcript_viewport_mut("r1").set_max_scroll(100);
    app.transcript_viewport_mut("r1").scroll_to_bottom();
    app.set_focus(FocusedPane::Composer);

    assert!(app.handle_key_event(alt('z')));
    assert!(app.ui_prefs.sidebar_hidden);
    assert!(app.handle_key_event(alt('z')));
    assert!(!app.ui_prefs.sidebar_hidden);

    assert!(app.handle_key_event(alt('k')));
    assert_eq!(app.transcript_viewport("r1").scroll_offset(), 90);
    assert!(app.handle_key_event(alt('j')));
    assert_eq!(app.transcript_viewport("r1").scroll_offset(), 100);

    app.switch_thread("c1");
    assert!(app.handle_key_event(alt('l')));
    assert_eq!(app.active_thread_id(), "t1");
    assert!(app.handle_key_event(alt('h')));
    assert_eq!(app.active_thread_id(), "c1");

    // Default Help Modal at 110x30 fits with max_scroll == 0 and accurate hints
    let mut default_app = build_diet_app();
    for preset in [KeymapPreset::Standard, KeymapPreset::MacOs] {
        default_app.ui_prefs.keymap.preset = preset;
        default_app.modals.active = Some(grein_tui::app::OverlayModal::Help(Default::default()));
        let help_screen = render_screen(&mut default_app, 110, 30);
        assert_eq!(
            default_app.modals.help().map_or(0, |h| h.max_scroll),
            0,
            "Help modal must fit 110x30 for {preset:?}:\n{help_screen}"
        );
        assert!(help_screen.contains("Ctrl+Shift+P"), "{help_screen}");
        assert!(help_screen.contains("Ctrl+G :"), "{help_screen}");
        assert!(help_screen.contains("Shift+↑/↓/←/→"), "{help_screen}");
        assert!(help_screen.contains("Ctrl+G z"), "{help_screen}");
        assert!(!help_screen.contains("Alt+1..9"), "{help_screen}");
        assert!(!help_screen.contains("Alt+Z"), "{help_screen}");
        assert!(!help_screen.contains("Alt+H"), "{help_screen}");
    }

    // Group Overview renders updated quick keys without [a] or [c]
    if default_app.is_help_active() {
        default_app.modals.active = None;
    }
    default_app.switch_thread("g1");
    default_app.set_focus(FocusedPane::Tree);
    let group_screen = render_screen(&mut default_app, 120, 26);
    assert!(
        group_screen.contains("[a] Agent · [s] Shell · [:] Palette"),
        "{group_screen}"
    );
    assert!(!group_screen.contains("[n]/[a]"), "{group_screen}");
}
