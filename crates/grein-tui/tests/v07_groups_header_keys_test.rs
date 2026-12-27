use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::ThreadKind;
use grein_tui::app::{shorten_terminal_cwd, App, AppAction, FocusedPane, SidebarView};
use grein_tui::engine_port::{
    AgentProviderInfo, HydratedSession, HydratedThread, ThreadMeta, TuiEngineEvent, TuiEnginePort,
    WorktreeEntry,
};
use grein_tui::keymap::BindableAction;
use grein_tui::render::render_app_mut;
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, run_with_engine_events};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;
use tokio::time::timeout;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn shift_char(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::SHIFT)
}

fn alt(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT)
}

fn make_meta(
    id: &str,
    parent: Option<&str>,
    kind: ThreadKind,
    cwd: Option<&str>,
    git_remote: Option<&str>,
    custom_name: Option<&str>,
) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        parent_thread_id: parent.map(str::to_string),
        inherited_turn_count: 0,
        merged: false,
        kind,
        cwd: cwd.map(str::to_string),
        git_branch: None,
        git_remote: git_remote.map(str::to_string),
        git_dirty: 0,
        custom_name: custom_name.map(str::to_string),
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

fn build_app_with_group() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "r1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "r1".to_string(),
                    title: "Root 1".to_string(),
                    custom_name: None,
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "g1".to_string(),
                    title: "Group 1".to_string(),
                    custom_name: Some("Backend".to_string()),
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a1".to_string(),
                    title: "API Worker".to_string(),
                    custom_name: None,
                    agent_provider: Some("codex".to_string()),
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "s1".to_string(),
                    title: "Terminal".to_string(),
                    custom_name: Some("Dev".to_string()),
                    agent_provider: None,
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
                make_meta(
                    "r1",
                    None,
                    ThreadKind::Agent,
                    None,
                    Some("rira/grein"),
                    None,
                ),
                make_meta("g1", None, ThreadKind::Group, None, None, Some("Backend")),
                ThreadMeta {
                    agent_provider: Some("codex".to_string()),
                    ..make_meta(
                        "a1",
                        Some("g1"),
                        ThreadKind::Agent,
                        Some("/tmp/repo"),
                        None,
                        None,
                    )
                },
                make_meta(
                    "s1",
                    Some("g1"),
                    ThreadKind::Terminal,
                    Some("/tmp/repo"),
                    None,
                    Some("Dev"),
                ),
            ],
        },
    );
    app.thread_store
        .thread_statuses
        .insert("a1".to_string(), "streaming".to_string());
    app
}

#[test]
fn test_option1_agent_pane_header_variants() {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "r-remote".to_string(),
            threads: vec![
                HydratedThread {
                    id: "r-remote".to_string(),
                    title: "Main".to_string(),
                    custom_name: None,
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "r-named-remote".to_string(),
                    title: "Main".to_string(),
                    custom_name: Some("Auth".to_string()),
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "r-cwd".to_string(),
                    title: "Root 3".to_string(),
                    custom_name: None,
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "r-fallback".to_string(),
                    title: "Root 4".to_string(),
                    custom_name: None,
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "c-named-placeholder".to_string(),
                    title: "Branch 2".to_string(),
                    custom_name: Some("Sub".to_string()),
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "c-title".to_string(),
                    title: "Feature Alt".to_string(),
                    custom_name: None,
                    agent_provider: None,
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
                make_meta(
                    "r-remote",
                    None,
                    ThreadKind::Agent,
                    Some("/tmp/a"),
                    Some("rira/grein"),
                    None,
                ),
                make_meta(
                    "r-named-remote",
                    None,
                    ThreadKind::Agent,
                    Some("/tmp/a"),
                    Some("rira/grein"),
                    Some("Auth"),
                ),
                make_meta(
                    "r-cwd",
                    None,
                    ThreadKind::Agent,
                    Some("/tmp/plain-dir"),
                    None,
                    None,
                ),
                make_meta("r-fallback", None, ThreadKind::Agent, None, None, None),
                make_meta(
                    "c-named-placeholder",
                    Some("r-remote"),
                    ThreadKind::Agent,
                    None,
                    None,
                    Some("Sub"),
                ),
                make_meta(
                    "c-title",
                    Some("r-remote"),
                    ThreadKind::Agent,
                    None,
                    None,
                    None,
                ),
            ],
        },
    );

    let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();

    // 1. Active root with git_remote
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let s1 = render_screen(&terminal);
    assert!(s1.contains(" ✦ rira/grein "), "{s1}");
    assert!(!s1.contains(" Transcript "), "{s1}");

    // 2. Active root with custom_name + git_remote
    app.switch_thread("r-named-remote");
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let s2 = render_screen(&terminal);
    assert!(s2.contains(" ✦ [Auth] · rira/grein "), "{s2}");

    // 3. Active root with cwd only (no git_remote)
    app.switch_thread("r-cwd");
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let s3 = render_screen(&terminal);
    assert!(s3.contains(" ✦ /tmp/plain-dir "), "{s3}");

    // 4. Non-preview root with cwd=None and git_remote=None falls back to shortened current_dir
    app.switch_thread("r-fallback");
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let s4 = render_screen(&terminal);
    let expected_cwd = shorten_terminal_cwd(&std::env::current_dir().unwrap().to_string_lossy());
    assert!(
        s4.contains(&format!(" ✦ {expected_cwd} ")),
        "Expected fallback cwd '{expected_cwd}' in:\n{s4}"
    );

    // 5. Preview child with custom_name and generic placeholder hides placeholder
    app.set_focus(FocusedPane::Tree);
    app.pending_actions.clear();
    let idx_sub = app
        .thread_store.tree
        .nodes
        .iter()
        .position(|n| matches!(n, grein_tui::ui::tree::TreeNode::Thread(t) if t.id == "c-named-placeholder"))
        .unwrap();
    app.thread_store.tree.select_index(idx_sub);
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let s5 = render_screen(&terminal);
    assert!(s5.contains(" ✦ [Sub] (Preview) "), "{s5}");

    // 6. Preview child with title only
    let idx_title = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, grein_tui::ui::tree::TreeNode::Thread(t) if t.id == "c-title"))
        .unwrap();
    app.thread_store.tree.select_index(idx_title);
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let s6 = render_screen(&terminal);
    assert!(s6.contains(" ✦ Feature Alt (Preview) "), "{s6}");
}

#[test]
fn test_group_creation_children_keys_and_slash_commands() {
    let mut app = build_app_with_group();
    app.ui_prefs.agent_providers = vec![AgentProviderInfo {
        id: "codex".to_string(),
        plugin_id: "codex".to_string(),
        display_name: "Codex".to_string(),
        kind: "acp".to_string(),
        available: true,
        executable: Some("codex".to_string()),
        is_default: true,
        install_hint: None,
    }];

    // /group and /folder from Composer (non-group active -> top-level group)
    app.set_focus(FocusedPane::Composer);
    app.submit_composer_prompt("/:group Platform");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateGroup {
            title: Some("Platform".to_string()),
            parent_thread_id: None,
        })
    );
    app.submit_composer_prompt("/:folder Infra");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateGroup {
            title: Some("Infra".to_string()),
            parent_thread_id: None,
        })
    );

    // In MANAGE · GREIN on non-group r1: 'c' toggles Control Tower (no CreateGroup); ':group' in palette creates top-level Group
    app.set_focus(FocusedPane::Tree);
    app.pending_actions.clear();
    assert!(app.handle_key_event(key(KeyCode::Char('c'))));
    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::CreateGroup { .. })));
    if app.is_control_tower_visible() {
        app.exit_control_tower();
        app.pending_actions.clear();
        app.set_focus(FocusedPane::Tree);
    }
    app.open_command_palette("group");
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateGroup {
            title: None,
            parent_thread_id: None,
        })
    );

    // Select Group g1 in Tree
    let g1_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, grein_tui::ui::tree::TreeNode::Thread(t) if t.id == "g1"))
        .unwrap();
    app.thread_store.tree.select_index(g1_idx);

    // ':group' on g1 creates nested Group inside g1
    app.open_command_palette("group");
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateGroup {
            title: None,
            parent_thread_id: Some("g1".to_string()),
        })
    );

    // 'a', 'f' on Group g1 create child Agent inside g1; retired 'n' is a no-op
    assert!(app.handle_key_event(key(KeyCode::Char('n'))));
    assert!(app.pending_actions.is_empty());
    for ch in ['a', 'f'] {
        assert!(app.handle_key_event(key(KeyCode::Char(ch))));
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::CreateAgentThread {
                title: None,
                cwd: None,
                parent_thread_id: Some("g1".to_string()),
                agent_provider: None,
            }),
            "key '{ch}' on Group must create child Agent inside g1"
        );
    }

    // Retired 'A' is no-op; ':agent' opens AgentPickerModal targeting g1; 's' inside picker is guarded; Enter spawns child Agent in g1
    assert!(app.handle_key_event(shift_char('A')));
    assert!(app.agent_picker().is_none());
    app.open_command_palette("agent");
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert!(app.agent_picker().is_some());
    assert!(app.handle_key_event(key(KeyCode::Char('s'))));
    assert!(app.pending_actions.is_empty());
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.to_ascii_lowercase().contains("group")));
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateAgentThread {
            title: None,
            cwd: None,
            parent_thread_id: Some("g1".to_string()),
            agent_provider: Some("codex".to_string()),
        })
    );

    // 's' creates child Terminal in g1; retired 'S' is no-op; ':term --root' creates root Terminal (parent=None)
    assert!(app.handle_key_event(key(KeyCode::Char('s'))));
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateTerminal {
            parent_thread_id: Some(ref pid),
            ..
        }) if pid == "g1"
    ));
    assert!(app.handle_key_event(shift_char('S')));
    assert!(app.pending_actions.is_empty());
    app.open_command_palette("term --root");
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateTerminal {
            parent_thread_id: None,
            ..
        })
    ));
}

#[test]
fn test_group_sidebar_rendering_overview_pane_and_interaction_guards() {
    let mut app = build_app_with_group();
    let mut terminal = Terminal::new(TestBackend::new(120, 26)).unwrap();

    // Expanded group shows disclosure icon ▾ and accurate footer count (1 group · 2 agents · 1 shell)
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let screen = render_screen(&terminal);
    assert!(screen.contains("▾ [Backend]"), "{screen}");
    assert!(screen.contains("1 group · 2 agents · 1 shell"), "{screen}");

    // Enter MANAGE and preview Group g1 -> Group Overview rendered, Composer hidden
    app.set_focus(FocusedPane::Tree);
    app.pending_actions.clear();
    let g1_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, grein_tui::ui::tree::TreeNode::Thread(t) if t.id == "g1"))
        .unwrap();
    app.thread_store.tree.select_index(g1_idx);
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let preview = render_screen(&terminal);
    assert!(preview.contains("Group Overview"), "{preview}");
    assert!(preview.contains("[Backend]"), "{preview}");
    assert!(preview.contains("API Worker"), "{preview}");
    assert!(preview.contains("[Dev]"), "{preview}");
    assert!(
        preview.contains("[a] Agent · [s] Shell · [:] Palette"),
        "{preview}"
    );
    assert!(!preview.contains(" Composer "), "{preview}");

    // Enter on Group g1 activates g1 and keeps focus on Tree (never Composer or Terminal)
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(app.active_thread_id(), "g1");
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    // set_focus(Composer) while active is Group stays on Tree
    app.set_focus(FocusedPane::Composer);
    assert_eq!(app.focused_pane(), FocusedPane::Tree);

    // Enter again on already-active g1 toggles fold -> collapsed ▸ and (+2)
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert!(app.thread_store.collapsed_threads.contains("g1"));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let collapsed = render_screen(&terminal);
    assert!(collapsed.contains("▸ [Backend] (+2)"), "{collapsed}");

    // Retired/unbound w, b, o, y on Group do not queue workspace actions; :worktree & :join commands guard Group
    app.pending_actions.clear();
    for ch in ['w', 'b', 'o', 'y'] {
        assert!(app.handle_key_event(key(KeyCode::Char(ch))));
        assert!(
            app.pending_actions.is_empty(),
            "retired key '{ch}' must not queue actions: {:?}",
            app.pending_actions
        );
    }
    app.open_command_palette("worktree");
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert!(app.pending_actions.is_empty());
    assert!(app.interaction.status_notice.is_some());

    // Child of Group (a1) cannot join into Group parent via :join
    app.switch_thread("a1");
    app.pending_actions.clear();
    app.set_focus(FocusedPane::Tree);
    app.pending_actions.clear();
    app.open_command_palette("join");
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert!(app.pending_actions.is_empty());
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.to_ascii_lowercase().contains("group")));

    // Clicking Group Overview right pane while Group active does not switch to Composer
    app.switch_thread("g1");
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let right_inner = app.interaction.pane_rects.right_inner.expect("right_inner");
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: right_inner.x + 1,
        row: right_inner.y + 1,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
}

#[test]
fn test_bindable_new_terminal_worktree_shift_s_and_macos_ctrl_g_z_fix() {
    // 1. BindableAction::{NewTerminal, NewRootTerminal}
    assert_eq!(
        BindableAction::from_str("new_terminal"),
        Some(BindableAction::NewTerminal)
    );
    assert_eq!(
        BindableAction::from_str("new_root_terminal"),
        Some(BindableAction::NewRootTerminal)
    );
    assert!(BindableAction::all().contains(&BindableAction::NewTerminal));
    assert!(BindableAction::all().contains(&BindableAction::NewRootTerminal));

    let mut app = build_app_with_group();
    app.ui_prefs
        .keymap
        .bind(BindableAction::NewTerminal, "alt+t")
        .unwrap();
    app.ui_prefs
        .keymap
        .bind(BindableAction::NewRootTerminal, "alt+shift+t")
        .unwrap();

    app.switch_thread("r1");
    app.set_focus(FocusedPane::Composer);
    assert!(app.handle_key_event(alt('t')));
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateTerminal {
            parent_thread_id: Some(ref pid),
            ..
        }) if pid == "r1"
    ));

    assert!(app.handle_key_event(KeyEvent::new(
        KeyCode::Char('T'),
        KeyModifiers::ALT | KeyModifiers::SHIFT
    )));
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateTerminal {
            parent_thread_id: None,
            ..
        })
    ));

    // 2. MANAGE · WORKTREES: 's' spawns child shell; retired 'S'/'w' are no-ops; BindableAction::NewRootTerminal still works
    app.worktree_panel.worktrees = vec![WorktreeEntry {
        path: "/repo/wt-feat".to_string(),
        repo_root: "/repo".to_string(),
        repo_name: "repo".to_string(),
        branch: Some("feat".to_string()),
        head_short: Some("abc".to_string()),
        is_primary: false,
        is_detached: false,
        is_grein_managed: true,
        dirty_count: 0,
        added_lines: 0,
        deleted_lines: 0,
        attached_thread_ids: Vec::new(),
    }];
    app.set_focus(FocusedPane::Tree);
    app.pending_actions.clear();
    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    app.worktree_panel.worktree_selected_idx = 1; // Entry
    assert!(app.handle_key_event(key(KeyCode::Char('s'))));
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateTerminal {
            parent_thread_id: Some(ref pid),
            cwd: Some(ref cwd),
            ..
        }) if pid == "r1" && cwd == "/repo/wt-feat"
    ));

    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    app.worktree_panel.worktree_selected_idx = 1;
    assert!(app.handle_key_event(shift_char('S')));
    assert!(app.pending_actions.is_empty());
    assert!(app.handle_key_event(KeyEvent::new(
        KeyCode::Char('T'),
        KeyModifiers::ALT | KeyModifiers::SHIFT
    )));
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateTerminal {
            parent_thread_id: None,
            cwd: Some(ref cwd),
            ..
        }) if cwd == "/repo/wt-feat"
    ));
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Grein);

    // Guard: Enter / :worktree in Worktrees while Group active
    app.switch_thread("g1");
    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    app.worktree_panel.worktree_selected_idx = 1;
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert!(app.pending_actions.is_empty());
    assert!(app.interaction.status_notice.is_some());
    app.interaction.status_notice = None;
    app.open_command_palette("worktree");
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert!(app.pending_actions.is_empty());
    assert!(app.interaction.status_notice.is_some());

    // 3. macOS Ctrl+G+z (holding Ctrl across Ctrl+G then Ctrl+Z / Ctrl+Shift+Z) & stale sub-inputs
    app.switch_thread("r1");
    app.worktree_panel.sidebar_view = SidebarView::Grein;
    app.set_focus(FocusedPane::Composer);
    assert!(!app.ui_prefs.sidebar_hidden);

    // Ctrl+G then Ctrl+Z hides sidebar and returns to WRITE Composer
    assert!(app.handle_key_event(ctrl('g')));
    assert!(app.handle_key_event(ctrl('z')));
    assert!(app.ui_prefs.sidebar_hidden);
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // While hidden: Ctrl+G unhides, then Ctrl+Z keeps sidebar visible and returns to WRITE
    assert!(app.handle_key_event(ctrl('g')));
    assert!(!app.ui_prefs.sidebar_hidden);
    assert!(app.handle_key_event(ctrl('z')));
    assert!(!app.ui_prefs.sidebar_hidden);
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Stale palette_active / worktree_filter_active / transcript_search.editing cleared by focus_tree()
    app.set_focus(FocusedPane::Tree);
    app.pending_actions.clear();
    app.open_command_palette("");
    app.worktree_panel.worktree_filter_active = true;
    app.interaction.transcript_search.editing = true;
    // Simulate mouse click on Composer then Ctrl+G + Ctrl+Z
    app.set_focus(FocusedPane::Composer);
    assert!(app.handle_key_event(ctrl('g')));
    assert!(!app.is_palette_active());
    assert!(!app.worktree_panel.worktree_filter_active);
    assert!(!app.interaction.transcript_search.editing);
    assert!(app.handle_key_event(ctrl('z')));
    assert!(app.ui_prefs.sidebar_hidden);
    assert_eq!(app.focused_pane(), FocusedPane::Composer);
}

struct GroupCapableEngine {
    events_tx: Mutex<Option<mpsc::UnboundedSender<TuiEngineEvent>>>,
    created_groups: Mutex<Vec<(Option<String>, Option<String>)>>,
}

impl GroupCapableEngine {
    fn new() -> Self {
        Self {
            events_tx: Mutex::new(None),
            created_groups: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait::async_trait]
impl TuiEnginePort for GroupCapableEngine {
    async fn hydrate_session(&self) -> io::Result<HydratedSession> {
        Ok(HydratedSession {
            active_thread_id: "r1".to_string(),
            threads: vec![HydratedThread {
                id: "r1".to_string(),
                title: "Main".to_string(),
                custom_name: None,
                agent_provider: None,
                turns: Vec::new(),
                ..HydratedThread::default()
            }],
        })
    }
    async fn send_turn(&self, _thread_id: &str, _prompt: &str) -> io::Result<()> {
        Ok(())
    }
    async fn fork_thread(&self, _thread_id: &str, _anchor_id: &str) -> io::Result<String> {
        Ok("fork-1".to_string())
    }
    async fn merge_thread(&self, _source_id: &str, _target_id: &str) -> io::Result<()> {
        Ok(())
    }
    async fn resolve_permission(&self, _request_id: &str, _approved: bool) -> io::Result<()> {
        Ok(())
    }
    async fn subscribe_events(&self) -> io::Result<mpsc::UnboundedReceiver<TuiEngineEvent>> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.events_tx.lock().unwrap() = Some(tx);
        Ok(rx)
    }
    async fn thread_metadata(&self) -> Result<Vec<ThreadMeta>, String> {
        Ok(vec![
            make_meta("r1", None, ThreadKind::Agent, None, Some("org/repo"), None),
            make_meta("g1", None, ThreadKind::Group, None, None, Some("Backend")),
        ])
    }
    async fn create_group(
        &self,
        title: Option<&str>,
        parent_thread_id: Option<&str>,
    ) -> io::Result<HydratedThread> {
        self.created_groups.lock().unwrap().push((
            title.map(str::to_string),
            parent_thread_id.map(str::to_string),
        ));
        Ok(HydratedThread {
            id: "g1".to_string(),
            title: "Group 1".to_string(),
            custom_name: title.map(str::to_string),
            agent_provider: None,
            turns: Vec::new(),
            ..HydratedThread::default()
        })
    }
}

#[tokio::test]
async fn test_runner_create_group_roundtrip_focuses_tree_and_renders_overview() {
    let engine = Arc::new(GroupCapableEngine::new());
    let engine_dyn: Arc<dyn TuiEnginePort> = engine.clone();
    let mut terminal = Terminal::new(TestBackend::new(110, 26)).unwrap();
    let (key_tx, key_rx) = mpsc::unbounded_channel();

    let handle = tokio::spawn(async move {
        run_with_engine_events(&mut terminal, App::new(), engine_dyn, key_rx).await?;
        Ok::<_, io::Error>(terminal)
    });

    tokio::time::sleep(Duration::from_millis(60)).await;
    for ch in "/:group Backend".chars() {
        let _ = key_tx.send(crossterm::event::Event::Key(key(KeyCode::Char(ch))));
    }
    let _ = key_tx.send(crossterm::event::Event::Key(key(KeyCode::Enter)));
    tokio::time::sleep(Duration::from_millis(120)).await;

    drop(key_tx);
    let terminal = timeout(Duration::from_secs(3), handle)
        .await
        .expect("runner exit")
        .unwrap()
        .unwrap();

    assert_eq!(
        engine.created_groups.lock().unwrap().as_slice(),
        &[(Some("Backend".to_string()), None)]
    );
    let screen = render_screen(&terminal);
    assert!(screen.contains("Group Overview"), "{screen}");
    assert!(screen.contains("▾ [Backend]"), "{screen}");
    assert!(!screen.contains(" Composer "), "{screen}");
}

#[test]
fn test_manage_a_and_s_spawn_siblings_while_group_spawns_children_and_f_forks() {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "r1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "r1".to_string(),
                    title: "Root 1".to_string(),
                    custom_name: None,
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "c1".to_string(),
                    title: "Agent Child".to_string(),
                    custom_name: None,
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "g1".to_string(),
                    title: "Group 1".to_string(),
                    custom_name: Some("Backend".to_string()),
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a1".to_string(),
                    title: "Group Agent".to_string(),
                    custom_name: None,
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "s1".to_string(),
                    title: "Terminal".to_string(),
                    custom_name: Some("Group Shell".to_string()),
                    agent_provider: None,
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
                make_meta("r1", None, ThreadKind::Agent, Some("/tmp/root"), None, None),
                make_meta(
                    "c1",
                    Some("r1"),
                    ThreadKind::Agent,
                    Some("/tmp/child"),
                    None,
                    None,
                ),
                make_meta("g1", None, ThreadKind::Group, None, None, Some("Backend")),
                make_meta(
                    "a1",
                    Some("g1"),
                    ThreadKind::Agent,
                    Some("/tmp/grp"),
                    None,
                    None,
                ),
                make_meta(
                    "s1",
                    Some("g1"),
                    ThreadKind::Terminal,
                    Some("/tmp/grp-sh"),
                    None,
                    Some("Group Shell"),
                ),
            ],
        },
    );
    app.set_focus(FocusedPane::Tree);
    app.pending_actions.clear();

    let select_id = |app: &mut App, id: &str| {
        let idx = app
            .thread_store
            .tree
            .nodes
            .iter()
            .position(|n| matches!(n, grein_tui::ui::tree::TreeNode::Thread(t) if t.id == id))
            .unwrap();
        app.thread_store.tree.select_index(idx);
    };

    // 1. Depth-0 root thread r1: 'a' and 's' spawn depth-0 siblings; 'f' forks child under r1
    select_id(&mut app, "r1");
    assert!(app.handle_key_event(key(KeyCode::Char('a'))));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateRoot {
            title: None,
            cwd: Some("/tmp/root".to_string()),
        })
    );
    assert!(app.handle_key_event(key(KeyCode::Char('s'))));
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateTerminal {
            parent_thread_id: None,
            cwd: Some(ref cwd),
            ..
        }) if cwd == "/tmp/root"
    ));
    assert!(app.handle_key_event(key(KeyCode::Char('f'))));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ForkBranch {
            source_thread_id: "r1".to_string(),
            title: None,
        })
    );

    // 2. Child under Agent (c1 -> parent r1): 'a' and 's' spawn siblings under r1; 'f' forks child under c1
    select_id(&mut app, "c1");
    assert!(app.handle_key_event(key(KeyCode::Char('a'))));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateAgentThread {
            title: None,
            cwd: Some("/tmp/child".to_string()),
            parent_thread_id: Some("r1".to_string()),
            agent_provider: None,
        })
    );
    assert!(app.handle_key_event(key(KeyCode::Char('s'))));
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateTerminal {
            parent_thread_id: Some(ref pid),
            cwd: Some(ref cwd),
            ..
        }) if pid == "r1" && cwd == "/tmp/child"
    ));
    assert!(app.handle_key_event(key(KeyCode::Char('f'))));
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::ForkBranch {
            source_thread_id: "c1".to_string(),
            title: None,
        })
    );

    // 3. Inside-Group Agent (a1 -> parent g1) and Shell (s1 -> parent g1): 'a' and 's' spawn siblings inside g1; 'f' forks under a1/s1
    for (id, expected_cwd) in [("a1", "/tmp/grp"), ("s1", "/tmp/grp-sh")] {
        select_id(&mut app, id);
        assert!(app.handle_key_event(key(KeyCode::Char('a'))));
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::CreateAgentThread {
                title: None,
                cwd: Some(expected_cwd.to_string()),
                parent_thread_id: Some("g1".to_string()),
                agent_provider: None,
            })
        );
        assert!(app.handle_key_event(key(KeyCode::Char('s'))));
        assert!(matches!(
            app.pending_actions.pop_front(),
            Some(AppAction::CreateTerminal {
                parent_thread_id: Some(ref pid),
                cwd: Some(ref cwd),
                ..
            }) if pid == "g1" && cwd == expected_cwd
        ));
        assert!(app.handle_key_event(key(KeyCode::Char('f'))));
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::ForkBranch {
                source_thread_id: id.to_string(),
                title: None,
            })
        );
    }

    // 4. Group g1 itself: 'a', 's', and 'f' continue to spawn children inside g1
    select_id(&mut app, "g1");
    for ch in ['a', 'f'] {
        assert!(app.handle_key_event(key(KeyCode::Char(ch))));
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
    assert!(app.handle_key_event(key(KeyCode::Char('s'))));
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateTerminal {
            parent_thread_id: Some(ref pid),
            cwd: None,
            ..
        }) if pid == "g1"
    ));
}
