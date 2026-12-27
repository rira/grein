use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::ThreadKind;
use grein_tui::app::{
    App, AppAction, ConfigPickerModal, FocusedPane, PendingPermission, RenamePromptState,
    SidebarView,
};
use grein_tui::engine_port::{
    AgentConfigChoice, AgentProviderInfo, HydratedSession, HydratedThread, PtyScreenSnapshot,
    ThreadMeta, TuiEngineEvent, WorktreeEntry,
};
use grein_tui::keymap::{BindableAction, KeyChord, Keymap};
use grein_tui::render::render_app_mut;
use grein_tui::runner::{apply_engine_event, apply_hydrated_session};
use grein_tui::theme::{ThemePickerModal, ThemePreset};
use grein_tui::ui::tree::TreeNode;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn shift(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::SHIFT)
}

fn make_meta(id: &str, parent: Option<&str>, kind: ThreadKind, cwd: Option<&str>) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        parent_thread_id: parent.map(str::to_string),
        inherited_turn_count: 0,
        merged: false,
        kind,
        cwd: cwd.map(str::to_string),
        git_branch: None,
        git_remote: None,
        git_dirty: 0,
        custom_name: None,
        agent_provider: None,
        workspace_root: None,
        ..ThreadMeta::default()
    }
}

fn render_screen(terminal: &Terminal<TestBackend>) -> String {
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

fn build_tree_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "r1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "r1".to_string(),
                    title: "Root One".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "c1".to_string(),
                    title: "Child 1".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "g1".to_string(),
                    title: "Grand 1".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "c2".to_string(),
                    title: "Child 2".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t1".to_string(),
                    title: "Terminal".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "r2".to_string(),
                    title: "Root Two".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "r2c1".to_string(),
                    title: "Root Two Child".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "r3".to_string(),
                    title: "Root Three".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
            ],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![
                make_meta("r1", None, ThreadKind::Agent, None),
                make_meta("c1", Some("r1"), ThreadKind::Agent, None),
                make_meta("g1", Some("c1"), ThreadKind::Agent, None),
                make_meta("c2", Some("r1"), ThreadKind::Agent, None),
                make_meta("t1", Some("r1"), ThreadKind::Terminal, Some("/tmp")),
                make_meta("r2", None, ThreadKind::Agent, None),
                make_meta("r2c1", Some("r2"), ThreadKind::Agent, None),
                make_meta("r3", None, ThreadKind::Agent, None),
            ],
        },
    );
    app
}

#[test]
fn test_keymap_shift_arrow_variants_aliases_and_one_to_one_defaults() {
    let km = Keymap::default();
    assert!(km.chords_for(BindableAction::PrevSibling).is_empty());
    assert!(km.chords_for(BindableAction::NextSibling).is_empty());
    assert_eq!(
        km.chords_for(BindableAction::TreeUp),
        &[KeyChord::new(KeyCode::Up, KeyModifiers::SHIFT)]
    );
    assert_eq!(
        km.chords_for(BindableAction::TreeDown),
        &[KeyChord::new(KeyCode::Down, KeyModifiers::SHIFT)]
    );
    assert_eq!(
        km.chords_for(BindableAction::TreeParent),
        &[KeyChord::new(KeyCode::Left, KeyModifiers::SHIFT)]
    );
    assert_eq!(
        km.chords_for(BindableAction::TreeChild),
        &[KeyChord::new(KeyCode::Right, KeyModifiers::SHIFT)]
    );

    for (alias, expected) in [
        ("tree_up", BindableAction::TreeUp),
        ("tree_prev", BindableAction::TreeUp),
        ("sibling_up", BindableAction::TreeUp),
        ("tree_down", BindableAction::TreeDown),
        ("tree_next", BindableAction::TreeDown),
        ("sibling_down", BindableAction::TreeDown),
        ("tree_parent", BindableAction::TreeParent),
        ("tree_up_level", BindableAction::TreeParent),
        ("parent_thread", BindableAction::TreeParent),
        ("tree_child", BindableAction::TreeChild),
        ("tree_down_level", BindableAction::TreeChild),
        ("child_thread", BindableAction::TreeChild),
        ("sibling_prev", BindableAction::PrevSibling),
        ("sibling_next", BindableAction::NextSibling),
    ] {
        assert_eq!(
            alias.parse::<BindableAction>().unwrap(),
            expected,
            "{alias}"
        );
        assert!(!expected.description().is_empty());
        assert!(BindableAction::all().contains(&expected));
        assert!(!expected.is_composer_completion());
    }

    assert_eq!(BindableAction::TreeUp.as_str(), "tree_up");
    assert_eq!(BindableAction::TreeDown.as_str(), "tree_down");
    assert_eq!(BindableAction::TreeParent.as_str(), "tree_parent");
    assert_eq!(BindableAction::TreeChild.as_str(), "tree_child");

    assert_eq!(
        km.match_write_key(shift(KeyCode::Up)),
        Some(BindableAction::TreeUp)
    );
    assert_eq!(
        km.match_write_key(shift(KeyCode::Down)),
        Some(BindableAction::TreeDown)
    );
    assert_eq!(
        km.match_write_key(shift(KeyCode::Left)),
        Some(BindableAction::TreeParent)
    );
    assert_eq!(
        km.match_write_key(shift(KeyCode::Right)),
        Some(BindableAction::TreeChild)
    );
    assert!(km
        .match_composer_completion_key(shift(KeyCode::Up))
        .is_none());
}

#[test]
fn test_shift_arrows_depth0_and_depth1_sibling_cycling_and_boundary_noops() {
    let mut app = build_tree_app();
    assert_eq!(app.active_thread_id(), "r1");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Depth-0 cycling: r1 -> r2 -> r3 -> r1
    assert!(app.handle_key_event(shift(KeyCode::Down)));
    assert_eq!(app.active_thread_id(), "r2");
    assert!(app.handle_key_event(shift(KeyCode::Down)));
    assert_eq!(app.active_thread_id(), "r3");
    assert!(app.handle_key_event(shift(KeyCode::Down)));
    assert_eq!(app.active_thread_id(), "r1");

    // Reverse depth-0 cycling: r1 -> r3 -> r2 -> r1
    assert!(app.handle_key_event(shift(KeyCode::Up)));
    assert_eq!(app.active_thread_id(), "r3");
    assert!(app.handle_key_event(shift(KeyCode::Up)));
    assert_eq!(app.active_thread_id(), "r2");
    assert!(app.handle_key_event(shift(KeyCode::Up)));
    assert_eq!(app.active_thread_id(), "r1");

    // Depth-1 cycling under r1: c1 -> c2 -> t1 -> c1 (never crosses into r2c1 or g1)
    app.switch_thread("c1");
    assert!(app.handle_key_event(shift(KeyCode::Down)));
    assert_eq!(app.active_thread_id(), "c2");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Stepping into Terminal child auto-switches focus to Terminal (WRITE mode preserved)
    assert!(app.handle_key_event(shift(KeyCode::Down)));
    assert_eq!(app.active_thread_id(), "t1");
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);

    // Wrap from t1 -> c1 auto-switches focus back to Composer
    assert!(app.handle_key_event(shift(KeyCode::Down)));
    assert_eq!(app.active_thread_id(), "c1");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Only-child under r2 stays a no-op
    app.switch_thread("r2c1");
    assert!(!app.step_sibling_at_current_depth(true));
    assert!(!app.step_sibling_at_current_depth(false));
    assert_eq!(app.active_thread_id(), "r2c1");
}

#[test]
fn test_shift_left_right_ascend_descend_memory_unfold_and_deletion_fallback() {
    let mut app = build_tree_app();
    assert_eq!(app.active_thread_id(), "r1");

    // Root boundary: Shift+Left is a no-op
    assert!(!app.ascend_to_parent_thread());
    assert_eq!(app.active_thread_id(), "r1");

    // Descend first time -> first direct child c1
    assert!(app.handle_key_event(shift(KeyCode::Right)));
    assert_eq!(app.active_thread_id(), "c1");

    // Move to sibling c2, then ascend -> records c2 as last_visited_child for r1
    assert!(app.handle_key_event(shift(KeyCode::Down)));
    assert_eq!(app.active_thread_id(), "c2");
    assert!(app.handle_key_event(shift(KeyCode::Left)));
    assert_eq!(app.active_thread_id(), "r1");
    assert_eq!(
        app.thread_store
            .last_visited_child
            .get("r1")
            .map(String::as_str),
        Some("c2")
    );

    // Collapse r1 in tree, then descend via Shift+Right -> auto-unfolds r1 and picks remembered c2
    app.set_focus(FocusedPane::Tree);
    app.handle_key_event(key(KeyCode::Char('H')));
    assert!(app.thread_store.collapsed_threads.contains("r1"));
    app.set_focus(FocusedPane::Composer);

    assert!(app.handle_key_event(shift(KeyCode::Right)));
    assert_eq!(app.active_thread_id(), "c2");
    assert!(!app.thread_store.collapsed_threads.contains("r1"));
    assert!(
        app.thread_store
            .tree
            .nodes
            .iter()
            .any(|n| matches!(n, TreeNode::Thread(t) if t.id == "c2")),
        "Unfolded child c2 must appear in tree nodes"
    );

    // Leaf boundary: c2 has no children -> Shift+Right is a no-op
    assert!(!app.descend_to_child_thread());
    assert_eq!(app.active_thread_id(), "c2");

    // Remembered Terminal child t1 auto-focuses Terminal on descend
    assert!(app.handle_key_event(shift(KeyCode::Down)));
    assert_eq!(app.active_thread_id(), "t1");
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);
    assert!(app.handle_key_event(shift(KeyCode::Left)));
    assert_eq!(app.active_thread_id(), "r1");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);
    assert!(app.handle_key_event(shift(KeyCode::Right)));
    assert_eq!(app.active_thread_id(), "t1");
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);

    // If remembered child t1 is deleted, descending from r1 falls back to first live child c1
    assert!(app.handle_key_event(shift(KeyCode::Left)));
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: "t1".to_string(),
            next_active_thread_id: "r1".to_string(),
        },
    );
    assert!(app.handle_key_event(shift(KeyCode::Right)));
    assert_eq!(app.active_thread_id(), "c1");
}

#[test]
fn test_terminal_alt_screen_passthrough_and_primary_screen_navigation() {
    let mut app = build_tree_app();
    app.switch_thread("t1");
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);

    // Alternate screen active -> Shift+Arrows pass \x1b[1;2A..D to PtyWrite without switching threads
    app.thread_store.pty_screens.insert(
        "t1".to_string(),
        PtyScreenSnapshot {
            alternate_screen: true,
            ..PtyScreenSnapshot::default()
        },
    );
    app.pending_actions.clear();

    for code in [KeyCode::Up, KeyCode::Down, KeyCode::Right, KeyCode::Left] {
        assert!(app.handle_key_event(shift(code)));
    }
    assert_eq!(app.active_thread_id(), "t1");
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);

    let writes: Vec<Vec<u8>> = app
        .pending_actions
        .drain(..)
        .filter_map(|a| match a {
            AppAction::PtyWrite { bytes, .. } => Some(bytes),
            _ => None,
        })
        .collect();
    assert_eq!(
        writes,
        vec![
            b"\x1b[1;2A".to_vec(),
            b"\x1b[1;2B".to_vec(),
            b"\x1b[1;2C".to_vec(),
            b"\x1b[1;2D".to_vec(),
        ]
    );

    // Primary screen -> Shift+Up steps to sibling c2 and switches focus to Composer
    app.thread_store
        .pty_screens
        .get_mut("t1")
        .unwrap()
        .alternate_screen = false;
    assert!(app.handle_key_event(shift(KeyCode::Up)));
    assert_eq!(app.active_thread_id(), "c2");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);
}

#[test]
fn test_composer_popups_single_line_and_unbound_shift_arrow_guards() {
    let mut app = build_tree_app();
    app.worktree_panel.worktrees = vec![
        WorktreeEntry {
            path: "/repo/wt-a".to_string(),
            repo_root: "/repo".to_string(),
            repo_name: "repo".to_string(),
            branch: Some("feat-a".to_string()),
            head_short: Some("abc".to_string()),
            is_primary: false,
            is_detached: false,
            is_grein_managed: true,
            dirty_count: 0,
            added_lines: 0,
            deleted_lines: 0,
            attached_thread_ids: Vec::new(),
        },
        WorktreeEntry {
            path: "/repo/wt-b".to_string(),
            repo_root: "/repo".to_string(),
            repo_name: "repo".to_string(),
            branch: Some("feat-b".to_string()),
            head_short: Some("def".to_string()),
            is_primary: false,
            is_detached: false,
            is_grein_managed: true,
            dirty_count: 0,
            added_lines: 0,
            deleted_lines: 0,
            attached_thread_ids: Vec::new(),
        },
    ];

    // Single-line Composer: plain Up/Down stay false
    app.composer.input_buffer = "single line".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();
    assert!(!app.handle_key_event(key(KeyCode::Up)));
    assert!(!app.handle_key_event(key(KeyCode::Down)));

    // Active /:wt popup does NOT block Shift+Down tree navigation
    app.composer.input_buffer = "/:wt ".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();
    app.sync_worktree_autocomplete(true);
    assert!(app.worktree_panel.worktree_autocomplete_open);
    assert!(app.handle_key_event(key(KeyCode::Down)));
    assert_eq!(app.worktree_panel.worktree_autocomplete_idx, 1);
    assert!(app.handle_key_event(shift(KeyCode::Down)));
    assert_eq!(app.active_thread_id(), "r2");

    // Active inline ghost-text autocomplete (!cmd shell history) does NOT block Shift+Up tree navigation
    app.composer.autocomplete_recent_prompts = vec!["!hello_world_prompt".to_string()];
    app.composer.input_buffer = "!hello".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();
    app.sync_composer_completion();
    assert!(app.composer.composer_completion.is_some());
    assert!(app.handle_key_event(shift(KeyCode::Up)));
    assert_eq!(app.active_thread_id(), "r1");

    // In MANAGE Worktrees view, Shift+Arrows preserve Worktrees view & active thread without ejecting
    app.set_focus(FocusedPane::Tree);
    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    let active_before = app.active_thread_id().to_string();
    let wt_idx_before = app.worktree_panel.worktree_selected_idx;
    for code in [KeyCode::Down, KeyCode::Up, KeyCode::Left, KeyCode::Right] {
        assert!(app.handle_key_event(shift(code)));
        assert_eq!(app.active_thread_id(), active_before);
        assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Worktrees);
        assert_eq!(app.focused_pane(), FocusedPane::Tree);
        assert_eq!(app.worktree_panel.worktree_selected_idx, wt_idx_before);
    }

    // Unbinding tree_up/down/parent/child must NOT fall back to plain arrow movement anywhere
    for action in [
        BindableAction::TreeUp,
        BindableAction::TreeDown,
        BindableAction::TreeParent,
        BindableAction::TreeChild,
    ] {
        app.ui_prefs.keymap.bind(action, "none").unwrap();
    }

    // Composer: unbound Shift+Arrows never move cursor
    app.set_focus(FocusedPane::Composer);
    app.composer.input_buffer = "line1\nline2".to_string();
    app.composer.cursor_position = 8; // middle of line2
    for code in [KeyCode::Up, KeyCode::Down, KeyCode::Left, KeyCode::Right] {
        assert!(!app.handle_key_event(shift(code)));
        assert_eq!(app.composer.cursor_position, 8);
    }

    // /:wt popup: unbound Shift+Up/Down never cycle popup
    app.composer.input_buffer = "/:wt ".to_string();
    app.composer.cursor_position = 5;
    app.sync_worktree_autocomplete(true);
    assert!(app.worktree_panel.worktree_autocomplete_open);
    assert_eq!(app.worktree_panel.worktree_autocomplete_idx, 0);
    assert!(!app.handle_key_event(shift(KeyCode::Down)));
    assert!(!app.handle_key_event(shift(KeyCode::Up)));
    assert_eq!(app.worktree_panel.worktree_autocomplete_idx, 0);

    // Grein Tree & Worktrees Tree: unbound Shift+Arrows do not move tree selection
    app.set_focus(FocusedPane::Tree);
    app.worktree_panel.sidebar_view = SidebarView::Grein;
    let sel_before = app.thread_store.tree.selected_index();
    for code in [KeyCode::Up, KeyCode::Down, KeyCode::Left, KeyCode::Right] {
        app.handle_key_event(shift(code));
        assert_eq!(app.thread_store.tree.selected_index(), sel_before);
    }

    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    app.worktree_panel.worktree_selected_idx = 1;
    for code in [KeyCode::Up, KeyCode::Down, KeyCode::Left, KeyCode::Right] {
        app.handle_key_event(shift(code));
        assert_eq!(app.worktree_panel.worktree_selected_idx, 1);
    }
}

#[test]
fn test_help_modal_at_110x30_fits_without_scroll_and_displays_shift_arrows() {
    let mut app = App::new();
    app.modals.active = Some(grein_tui::app::OverlayModal::Help(Default::default()));
    let mut terminal = Terminal::new(TestBackend::new(110, 30)).unwrap();
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    assert_eq!(app.modals.help().map_or(0, |h| h.max_scroll), 0);

    let screen = render_screen(&terminal);
    assert!(
        !screen.contains("Alt+H / Alt+L"),
        "Help modal must omit retired Alt+H / Alt+L:\n{screen}"
    );
    assert!(
        screen.contains("Ctrl+Shift+P"),
        "Help modal must display Ctrl+Shift+P:\n{screen}"
    );
    assert!(
        screen.contains("Shift+↑/↓/←/→"),
        "Help modal must display Shift+↑/↓/←/→ hint:\n{screen}"
    );
    assert!(
        screen.contains("Esc, q, or ? to close"),
        "Help modal must fit cleanly without scrolling at 110x30:\n{screen}"
    );
}

#[test]
fn test_unbound_shift_arrows_in_legacy_transcript_do_not_scroll() {
    let mut app = build_tree_app();
    app.transcript_viewport_mut("r1").set_max_scroll(50);
    app.transcript_viewport_mut("r1").scroll_up(25);
    app.set_focus(FocusedPane::Transcript);

    // Plain Up/Down scroll the legacy Transcript pane when unbound
    assert!(app.handle_key_event(key(KeyCode::Up)));
    assert_eq!(app.transcript_viewport("r1").scroll_offset(), 24);
    assert!(app.handle_key_event(key(KeyCode::Down)));
    assert_eq!(app.transcript_viewport("r1").scroll_offset(), 25);

    // Unbind tree_up/down/parent/child; Shift+Up/Down must NOT fall through to plain Up/Down
    for action in [
        BindableAction::TreeUp,
        BindableAction::TreeDown,
        BindableAction::TreeParent,
        BindableAction::TreeChild,
    ] {
        app.ui_prefs.keymap.bind(action, "none").unwrap();
    }

    assert!(!app.handle_key_event(shift(KeyCode::Up)));
    assert_eq!(app.transcript_viewport("r1").scroll_offset(), 25);
    assert!(!app.handle_key_event(shift(KeyCode::Down)));
    assert_eq!(app.transcript_viewport("r1").scroll_offset(), 25);
    assert_eq!(app.active_thread_id(), "r1");
    assert_eq!(app.focused_pane(), FocusedPane::Transcript);
}

#[test]
fn test_super_hyper_meta_modifiers_never_alias_shift_or_plain_arrows() {
    let km = Keymap::default();
    let shift_up_chord = KeyChord::new(KeyCode::Up, KeyModifiers::SHIFT);

    for extra in [KeyModifiers::SUPER, KeyModifiers::HYPER, KeyModifiers::META] {
        let mod_shift_up = KeyEvent::new(KeyCode::Up, extra | KeyModifiers::SHIFT);
        let mod_up = KeyEvent::new(KeyCode::Up, extra);
        let mod_down = KeyEvent::new(KeyCode::Down, extra);
        let mod_shift_down = KeyEvent::new(KeyCode::Down, extra | KeyModifiers::SHIFT);
        let mod_tab = KeyEvent::new(KeyCode::Tab, extra);
        let mod_shift_tab = KeyEvent::new(KeyCode::Tab, extra | KeyModifiers::SHIFT);
        let mod_ctrl_g = KeyEvent::new(KeyCode::Char('g'), extra | KeyModifiers::CONTROL);
        let mod_alt_z = KeyEvent::new(KeyCode::Char('z'), extra | KeyModifiers::ALT);

        assert!(!shift_up_chord.matches(mod_shift_up));
        assert_eq!(km.match_write_key(mod_shift_up), None);
        assert_eq!(km.match_write_key(mod_up), None);
        assert_eq!(km.match_write_key(mod_shift_down), None);
        assert_eq!(km.match_write_key(mod_down), None);
        assert_eq!(km.match_write_key(mod_ctrl_g), None);
        assert_eq!(km.match_write_key(mod_alt_z), None);
        assert_eq!(km.match_composer_completion_key(mod_tab), None);
        assert_eq!(km.match_composer_completion_key(mod_shift_tab), None);
    }

    // Valid CONTROL, ALT, SHIFT, and AltGr chords continue to match/ignore properly
    assert_eq!(
        km.match_write_key(shift(KeyCode::Up)),
        Some(BindableAction::TreeUp)
    );
    assert_eq!(
        km.match_write_key(KeyEvent::new(
            KeyCode::Char('@'),
            KeyModifiers::CONTROL | KeyModifiers::ALT
        )),
        None
    );

    // Central key router must reject SUPER/HYPER/META across all panes
    let mut app = build_tree_app();
    app.composer.input_buffer = "line1\nline2".to_string();
    app.composer.cursor_position = 8;
    app.transcript_viewport_mut("r1").set_max_scroll(50);
    app.transcript_viewport_mut("r1").scroll_up(25);

    // 1. Composer
    app.set_focus(FocusedPane::Composer);
    for ev in [
        KeyEvent::new(KeyCode::Up, KeyModifiers::SUPER | KeyModifiers::SHIFT),
        KeyEvent::new(KeyCode::Up, KeyModifiers::SUPER),
        KeyEvent::new(KeyCode::Down, KeyModifiers::SUPER | KeyModifiers::SHIFT),
        KeyEvent::new(KeyCode::Down, KeyModifiers::HYPER),
        KeyEvent::new(KeyCode::Up, KeyModifiers::META),
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::SUPER),
    ] {
        assert!(!app.handle_key_event(ev), "Composer should ignore {ev:?}");
    }
    assert_eq!(app.active_thread_id(), "r1");
    assert_eq!(app.composer.cursor_position, 8);
    assert_eq!(app.composer.input_buffer, "line1\nline2");

    // AltGr remains intact in Composer
    assert!(app.handle_key_event(KeyEvent::new(
        KeyCode::Char('@'),
        KeyModifiers::CONTROL | KeyModifiers::ALT
    )));
    assert_eq!(app.composer.input_buffer, "line1\nli@ne2");

    // 2. Tree (Grein & Worktrees)
    app.set_focus(FocusedPane::Tree);
    app.thread_store.tree.select_index(1);
    for ev in [
        KeyEvent::new(KeyCode::Up, KeyModifiers::SUPER | KeyModifiers::SHIFT),
        KeyEvent::new(KeyCode::Up, KeyModifiers::SUPER),
        KeyEvent::new(KeyCode::Down, KeyModifiers::SUPER),
    ] {
        assert!(!app.handle_key_event(ev), "Tree should ignore {ev:?}");
        assert!(app.handle_key_tree(ev).is_none());
    }
    assert_eq!(app.active_thread_id(), "r1");
    assert_eq!(app.thread_store.tree.selected_index(), Some(1));

    // 3. Legacy Transcript
    app.set_focus(FocusedPane::Transcript);
    for ev in [
        KeyEvent::new(KeyCode::Up, KeyModifiers::SUPER | KeyModifiers::SHIFT),
        KeyEvent::new(KeyCode::Up, KeyModifiers::SUPER),
        KeyEvent::new(KeyCode::Down, KeyModifiers::SUPER | KeyModifiers::SHIFT),
        KeyEvent::new(KeyCode::Down, KeyModifiers::SUPER),
    ] {
        assert!(!app.handle_key_event(ev), "Transcript should ignore {ev:?}");
    }
    assert_eq!(app.active_thread_id(), "r1");
    assert_eq!(app.transcript_viewport("r1").scroll_offset(), 25);

    // 4. Terminal (primary & alternate screen)
    app.switch_thread("t1");
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);
    app.pending_actions.clear();
    assert!(!app.handle_key_event(KeyEvent::new(
        KeyCode::Up,
        KeyModifiers::SUPER | KeyModifiers::SHIFT
    )));
    app.thread_store.pty_screens.insert(
        "t1".to_string(),
        PtyScreenSnapshot {
            alternate_screen: true,
            ..PtyScreenSnapshot::default()
        },
    );
    assert!(!app.handle_key_event(KeyEvent::new(
        KeyCode::Up,
        KeyModifiers::SUPER | KeyModifiers::SHIFT
    )));
    assert_eq!(app.active_thread_id(), "t1");
    assert!(app.pending_actions.is_empty());

    // 5. Worktrees Tree view and active modals also ignore SUPER/HYPER/META
    app.set_focus(FocusedPane::Tree);
    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    app.worktree_panel.worktree_selected_idx = 0;
    assert!(!app.handle_key_event(KeyEvent::new(
        KeyCode::Down,
        KeyModifiers::SUPER | KeyModifiers::SHIFT
    )));
    assert!(!app.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::SUPER)));
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Worktrees);
    assert_eq!(app.worktree_panel.worktree_selected_idx, 0);

    app.push_permission(PendingPermission::simple("perm-1", "Test"));
    assert!(!app.handle_key_event(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::SUPER)));
    assert!(app.active_permission().is_some());
    assert!(app.pending_actions.is_empty());
}

#[test]
fn test_shift_arrows_are_not_treated_as_plain_movement_in_pickers_modals_and_composer() {
    use grein_tui::app::AgentPickerModal;

    // 1. Config Picker
    let mut app = build_tree_app();
    app.modals.active = Some(grein_tui::app::OverlayModal::ConfigPicker(
        ConfigPickerModal {
            thread_id: "r1".to_string(),
            config_id: "model".to_string(),
            title: "Model".to_string(),
            current_value: "b".to_string(),
            options: vec![
                AgentConfigChoice {
                    value: "a".to_string(),
                    name: "A".to_string(),
                    description: None,
                },
                AgentConfigChoice {
                    value: "b".to_string(),
                    name: "B".to_string(),
                    description: None,
                },
                AgentConfigChoice {
                    value: "c".to_string(),
                    name: "C".to_string(),
                    description: None,
                },
            ],
            selected_index: 1,
            set_default: false,
        },
    ));
    app.handle_key_event(shift(KeyCode::Up));
    app.handle_key_event(shift(KeyCode::Down));
    assert_eq!(app.config_picker().unwrap().selected_index, 1);
    app.handle_key_event(key(KeyCode::Down));
    assert_eq!(app.config_picker().unwrap().selected_index, 2);

    // 2. Theme Picker
    let mut app = build_tree_app();
    app.modals.active = Some(grein_tui::app::OverlayModal::Settings(ThemePickerModal {
        selected_idx: 1,
        original_preset: ThemePreset::TokyoNight,
        original_overrides: Default::default(),
        ..ThemePickerModal::default()
    }));
    app.handle_key_event(shift(KeyCode::Up));
    app.handle_key_event(shift(KeyCode::Down));
    assert_eq!(app.theme_picker().unwrap().selected_idx, 1);
    app.handle_key_event(key(KeyCode::Down));
    assert_eq!(app.theme_picker().unwrap().selected_idx, 2);

    // 3. Agent Picker
    let mut app = build_tree_app();
    app.ui_prefs.agent_providers = vec![
        AgentProviderInfo {
            id: "a".to_string(),
            plugin_id: "p.a".to_string(),
            display_name: "A".to_string(),
            kind: "a".to_string(),
            available: true,
            executable: None,
            is_default: true,
            install_hint: None,
        },
        AgentProviderInfo {
            id: "b".to_string(),
            plugin_id: "p.b".to_string(),
            display_name: "B".to_string(),
            kind: "b".to_string(),
            available: true,
            executable: None,
            is_default: false,
            install_hint: None,
        },
        AgentProviderInfo {
            id: "c".to_string(),
            plugin_id: "p.c".to_string(),
            display_name: "C".to_string(),
            kind: "c".to_string(),
            available: true,
            executable: None,
            is_default: false,
            install_hint: None,
        },
    ];
    app.modals.active = Some(grein_tui::app::OverlayModal::AgentPicker(
        AgentPickerModal {
            selected_idx: 1,
            target_thread_id: "r1".to_string(),
        },
    ));
    app.handle_key_event(shift(KeyCode::Up));
    app.handle_key_event(shift(KeyCode::Down));
    assert_eq!(app.agent_picker().unwrap().selected_idx, 1);
    app.handle_key_event(key(KeyCode::Down));
    assert_eq!(app.agent_picker().unwrap().selected_idx, 2);

    // 4. Help Modal (normal and filter mode)
    let mut app = build_tree_app();
    app.modals.active = Some(grein_tui::app::OverlayModal::Help(Default::default()));
    app.modals.help_mut().unwrap().max_scroll = 20;
    app.modals.help_mut().unwrap().scroll_offset = 5;
    app.handle_key_event(shift(KeyCode::Up));
    app.handle_key_event(shift(KeyCode::Down));
    assert_eq!(app.modals.help().map_or(0, |h| h.scroll_offset), 5);
    app.modals.help_mut().unwrap().filter_active = true;
    app.handle_key_event(shift(KeyCode::Up));
    app.handle_key_event(shift(KeyCode::Down));
    assert_eq!(app.modals.help().map_or(0, |h| h.scroll_offset), 5);
    app.handle_key_event(key(KeyCode::Down));
    assert_eq!(app.modals.help().map_or(0, |h| h.scroll_offset), 6);

    // 5. Command Palette
    let mut app = build_tree_app();
    app.set_focus(FocusedPane::Tree);
    app.open_command_palette("");
    {
        let p = app.modals.palette_mut().unwrap();
        p.input.buffer = "theme".to_string();
        p.input.cursor = 2;
        p.match_idx = 0;
    }
    app.handle_key_event(shift(KeyCode::Left));
    app.handle_key_event(shift(KeyCode::Right));
    app.handle_key_event(shift(KeyCode::Up));
    app.handle_key_event(shift(KeyCode::Down));
    assert_eq!(app.modals.palette().unwrap().input.cursor, 2);
    assert_eq!(app.modals.palette().unwrap().match_idx, 0);

    // 6. Inline Rename Prompt
    let mut app = build_tree_app();
    app.set_focus(FocusedPane::Tree);
    app.interaction.rename_prompt = Some(RenamePromptState {
        thread_id: "r1".to_string(),
        buffer: "hello".to_string(),
        cursor: 2,
    });
    app.handle_key_event(shift(KeyCode::Left));
    app.handle_key_event(shift(KeyCode::Right));
    assert_eq!(app.interaction.rename_prompt.as_ref().unwrap().cursor, 2);
    app.handle_key_event(key(KeyCode::Right));
    assert_eq!(app.interaction.rename_prompt.as_ref().unwrap().cursor, 3);

    // 7. Composer Ctrl/Alt+Shift+Left/Right must not strip Shift
    let mut app = build_tree_app();
    app.set_focus(FocusedPane::Composer);
    app.composer.input_buffer = "alpha beta gamma".to_string();
    app.composer.cursor_position = 8;
    assert!(app.handle_key_event(KeyEvent::new(
        KeyCode::Left,
        KeyModifiers::ALT | KeyModifiers::SHIFT,
    )));
    assert_eq!(app.composer.cursor_position, 8);
    assert!(app.handle_key_event(KeyEvent::new(
        KeyCode::Right,
        KeyModifiers::ALT | KeyModifiers::SHIFT,
    )));
    assert_eq!(app.composer.cursor_position, 8);
    app.ui_prefs
        .keymap
        .bind(BindableAction::ResizePaneLeft, "none")
        .unwrap();
    app.ui_prefs
        .keymap
        .bind(BindableAction::ResizePaneRight, "none")
        .unwrap();
    assert!(!app.handle_key_event(KeyEvent::new(
        KeyCode::Left,
        KeyModifiers::ALT | KeyModifiers::SHIFT,
    )));
    assert_eq!(app.composer.cursor_position, 8);
    assert!(!app.handle_key_event(KeyEvent::new(
        KeyCode::Right,
        KeyModifiers::ALT | KeyModifiers::SHIFT,
    )));
    assert_eq!(app.composer.cursor_position, 8);

    // Ctrl+Shift+Left/Right defaults to FocusPaneLeft/FocusPaneRight (no-op on cursor position);
    // once unbound, Composer must still not strip Shift into word-jump.
    assert!(app.handle_key_event(KeyEvent::new(
        KeyCode::Left,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    )));
    assert_eq!(app.composer.cursor_position, 8);
    assert!(app.handle_key_event(KeyEvent::new(
        KeyCode::Right,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    )));
    assert_eq!(app.composer.cursor_position, 8);
    app.ui_prefs
        .keymap
        .bind(BindableAction::FocusPaneLeft, "none")
        .unwrap();
    app.ui_prefs
        .keymap
        .bind(BindableAction::FocusPaneRight, "none")
        .unwrap();
    assert!(!app.handle_key_event(KeyEvent::new(
        KeyCode::Left,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    )));
    assert_eq!(app.composer.cursor_position, 8);
    assert!(!app.handle_key_event(KeyEvent::new(
        KeyCode::Right,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    )));
    assert_eq!(app.composer.cursor_position, 8);
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL)));
    assert_eq!(app.composer.cursor_position, 6);
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Right, KeyModifiers::ALT)));
    assert_eq!(app.composer.cursor_position, 10);
}

#[test]
fn test_manage_grein_shift_arrows_navigate_from_highlighted_cursor_and_fallback() {
    let mut app = build_tree_app();
    app.set_focus(FocusedPane::Tree);
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Grein);
    assert_eq!(app.active_thread_id(), "r1");

    // Move sidebar highlight cursor down to r2 without activating it (active_thread_id stays r1)
    let r2_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, TreeNode::Thread(t) if t.id == "r2"))
        .expect("r2 node present");
    app.thread_store.tree.select_index(r2_idx);
    assert_eq!(app.active_thread_id(), "r1");

    // Shift+Right in MANAGE descends from highlighted cursor r2 -> r2c1 (not from active r1 -> c1)
    assert!(app.handle_key_event(shift(KeyCode::Right)));
    assert_eq!(app.active_thread_id(), "r2c1");
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Grein);

    // Highlight c1 while active_thread_id is r2c1; Shift+Down steps from c1 -> c2
    let c1_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, TreeNode::Thread(t) if t.id == "c1"))
        .expect("c1 node present");
    app.thread_store.tree.select_index(c1_idx);
    assert!(app.handle_key_event(shift(KeyCode::Down)));
    assert_eq!(app.active_thread_id(), "c2");
    assert_eq!(app.focused_pane(), FocusedPane::Tree);

    // Highlight g1 while active_thread_id is c2; Shift+Left ascends from g1 -> c1
    let g1_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, TreeNode::Thread(t) if t.id == "g1"))
        .expect("g1 node present");
    app.thread_store.tree.select_index(g1_idx);
    assert!(app.handle_key_event(shift(KeyCode::Left)));
    assert_eq!(app.active_thread_id(), "c1");
    assert_eq!(app.focused_pane(), FocusedPane::Tree);

    // Fallback: if no node is highlighted (empty tree selection), falls back to active_thread_id
    app.thread_store.tree.nodes.clear();
    assert!(app.handle_key_event(shift(KeyCode::Down)));
    assert_eq!(app.active_thread_id(), "c2");
}

#[test]
fn test_keymap_normalize_preserves_shift_on_space_digits_non_ascii_and_unifies_backtab() {
    use crossterm::event::Event;
    use grein_tui::terminal_decoder::TerminalInputDecoder;

    let shift_space = KeyChord::parse("shift+space").unwrap();
    let plain_space = KeyChord::parse("space").unwrap();
    assert_ne!(shift_space, plain_space);
    assert_eq!(shift_space.code, KeyCode::Char(' '));
    assert_eq!(shift_space.modifiers, KeyModifiers::SHIFT);

    let shift_one = KeyChord::parse("shift+1").unwrap();
    let plain_one = KeyChord::parse("1").unwrap();
    assert_ne!(shift_one, plain_one);
    assert_eq!(shift_one.code, KeyCode::Char('1'));
    assert_eq!(shift_one.modifiers, KeyModifiers::SHIFT);

    let shift_aa = KeyChord::parse("shift+å").unwrap();
    let plain_aa = KeyChord::parse("å").unwrap();
    assert_ne!(shift_aa, plain_aa);
    assert_eq!(
        KeyChord::new(KeyCode::Char('Å'), KeyModifiers::SHIFT),
        KeyChord::new(KeyCode::Char('Å'), KeyModifiers::NONE)
    );

    let parsed_ctrl_shift_tab = KeyChord::parse("ctrl+shift+tab").unwrap();
    let mut dec = TerminalInputDecoder::new();
    let csi_z = dec.feed(b"\x1b[1;5Z");
    let kitty_u = dec.feed(b"\x1b[9;6u");
    let Event::Key(csi_z_key) = csi_z[0].event else {
        panic!("expected key event");
    };
    let Event::Key(kitty_u_key) = kitty_u[0].event else {
        panic!("expected key event");
    };
    let csi_z_chord = KeyChord::from_event(csi_z_key).unwrap();
    let kitty_u_chord = KeyChord::from_event(kitty_u_key).unwrap();
    assert_eq!(parsed_ctrl_shift_tab, csi_z_chord);
    assert_eq!(parsed_ctrl_shift_tab, kitty_u_chord);
    assert_eq!(parsed_ctrl_shift_tab.code, KeyCode::BackTab);
    assert_eq!(parsed_ctrl_shift_tab.modifiers, KeyModifiers::CONTROL);
}
