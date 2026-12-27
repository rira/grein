use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use grein_core::ThreadKind;
use grein_tui::app::{App, AppAction, SidebarView, ThreadItem};
use grein_tui::engine_port::{
    SubagentSnapshot, SubagentStatus, ThreadMeta, TuiEngineEvent, UserPreferencesSnapshot,
    WorktreeEntry,
};
use grein_tui::render::render_app_mut;
use grein_tui::runner::apply_engine_event;
use grein_tui::theme::ThemePreset;
use grein_tui::FocusedPane;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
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

fn build_multi_kind_app() -> App {
    let mut app = App::new();
    app.thread_store.threads = vec![
        ThreadItem {
            id: "a1".to_string(),
            title: "Agent One".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "g1".to_string(),
            title: "Backend".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "t1".to_string(),
            title: "Shell".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
    ];
    app.thread_store.thread_meta.insert(
        "a1".to_string(),
        ThreadMeta {
            thread_id: "a1".to_string(),
            kind: ThreadKind::Agent,
            git_branch: Some("feat/very-long-branch-name".to_string()),
            agent_provider: Some("alpha".to_string()),
            ..ThreadMeta::default()
        },
    );
    app.thread_store.thread_meta.insert(
        "g1".to_string(),
        ThreadMeta {
            thread_id: "g1".to_string(),
            kind: ThreadKind::Group,
            ..ThreadMeta::default()
        },
    );
    app.thread_store.thread_meta.insert(
        "t1".to_string(),
        ThreadMeta {
            thread_id: "t1".to_string(),
            kind: ThreadKind::Terminal,
            cwd: Some("/tmp".to_string()),
            ..ThreadMeta::default()
        },
    );
    app.switch_thread("a1");
    app
}

#[test]
fn mf1_commands_group_guards_and_completion_sync() {
    let mut app = build_multi_kind_app();
    app.worktree_panel.worktrees = vec![WorktreeEntry {
        path: "/repo/wt-auth".to_string(),
        repo_root: "/repo".to_string(),
        repo_name: "repo".to_string(),
        branch: Some("feat/auth".to_string()),
        head_short: Some("abc1234".to_string()),
        is_primary: false,
        is_detached: false,
        is_grein_managed: true,
        dirty_count: 0,
        added_lines: 0,
        deleted_lines: 0,
        attached_thread_ids: Vec::new(),
    }];

    // Switch to Group g1
    app.switch_thread("g1");
    app.pending_actions.clear();

    // /worktree and /wt (with and without args, both direct and palette) on Group do not dispatch worktree actions
    for cmd in ["/worktree", "/wt", "/wt feat/auth"] {
        app.interaction.status_notice = None;
        assert!(app.execute_slash_command(cmd, false));
        assert!(
            app.pending_actions.is_empty(),
            "'{cmd}' on Group must not dispatch worktree action: {:?}",
            app.pending_actions
        );
        assert!(app
            .interaction
            .status_notice
            .as_deref()
            .is_some_and(|s| s.to_ascii_lowercase().contains("group")));
    }

    // Palette :worktree / :fork while Group g1 is selected in Tree (even when Agent a1 is active)
    app.switch_thread("a1");
    app.set_focus(FocusedPane::Tree);
    let g1_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, grein_tui::ui::tree::TreeNode::Thread(t) if t.id == "g1"))
        .unwrap();
    app.thread_store.tree.select_index(g1_idx);
    app.interaction.status_notice = None;
    app.execute_sidebar_command("worktree");
    assert!(app.pending_actions.is_empty(), "{:?}", app.pending_actions);
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|s| s.to_ascii_lowercase().contains("group")));
    app.execute_sidebar_command("fork pal-child");
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateAgentThread {
            title: Some("pal-child".to_string()),
            cwd: None,
            parent_thread_id: Some("g1".to_string()),
            agent_provider: None,
        })
    );

    // /branch, /fork, /grein on active Group g1 create child agent instead of ForkBranch
    app.switch_thread("g1");
    for (cmd, expected_title) in [
        ("/branch", None),
        ("/fork api-worker", Some("api-worker".to_string())),
        ("/grein sub", Some("sub".to_string())),
    ] {
        assert!(app.execute_slash_command(cmd, false));
        assert_eq!(
            app.pending_actions.pop_front(),
            Some(AppAction::CreateAgentThread {
                title: expected_title,
                cwd: None,
                parent_thread_id: Some("g1".to_string()),
                agent_provider: None,
            }),
            "'{cmd}' on Group must create child agent"
        );
    }

    // /usage and /context on Group and Terminal report via status_notice without polluting transcripts/blocks
    for id in ["g1", "t1"] {
        app.switch_thread(id);
        for cmd in ["/usage", "/context"] {
            app.interaction.status_notice = None;
            assert!(app.execute_slash_command(cmd, false));
            assert!(
                app.interaction.status_notice.is_some(),
                "'{cmd}' on {id} must set status_notice"
            );
            assert!(
                app.thread_store.active_transcript_md.is_empty(),
                "'{cmd}' on {id} must not pollute active_transcript_md"
            );
            assert!(
                app.thread_store
                    .thread_transcripts
                    .get(id)
                    .is_none_or(|s| s.is_empty()),
                "'{cmd}' on {id} must not pollute thread_transcripts"
            );
            assert!(
                app.thread_store
                    .thread_blocks
                    .get(id)
                    .is_none_or(|b| b.is_empty()),
                "'{cmd}' on {id} must not pollute thread_blocks"
            );
        }
    }

    // Autocomplete sync: /:group, /:folder, /:usage, /:context
    app.switch_thread("a1");
    app.set_focus(FocusedPane::Composer);
    for (typed, expected) in [
        ("/:gro", "/:group"),
        ("/:fol", "/:folder"),
        ("/:usa", "/:usage"),
        ("/:con", "/:context"),
    ] {
        app.composer.input_buffer = typed.to_string();
        app.composer.cursor_position = typed.len();
        app.sync_composer_completion();
        let matches: Vec<String> = app
            .composer
            .composer_completion
            .as_ref()
            .map(|c| c.matches.iter().map(|m| m.full_text.clone()).collect())
            .unwrap_or_default();
        assert!(
            matches.iter().any(|m| m == expected),
            "expected '{expected}' for '{typed}' in {matches:?}"
        );
    }
}

#[test]
fn mf2_chrome_narrow_terminal_preserves_subagent_count_with_and_without_notice() {
    let mut app = build_multi_kind_app();
    app.ui_prefs.chrome_visibility.show_subagents = true;
    app.thread_store.thread_agent_meta.insert(
        "a1".to_string(),
        (
            Some("claude-sonnet-4".to_string()),
            Some("plan".to_string()),
            None,
        ),
    );
    app.thread_store.thread_subagents.insert(
        "a1".to_string(),
        (1..=3)
            .map(|i| SubagentSnapshot {
                id: format!("sa-{i}"),
                role: format!("Worker {i}"),
                agent_type: "research".to_string(),
                model: None,
                activity: None,
                status: SubagentStatus::Running,
                started_at_ms: 0,
                completed_at_ms: None,
            })
            .collect(),
    );

    for width in [45u16, 55, 72] {
        app.interaction.status_notice = None;
        let screen = render_screen(&mut app, width, 24);
        let status_line = screen.lines().last().unwrap_or("");
        assert!(
            status_line.contains("3 active subagents"),
            "width={width} without notice must preserve '3 active subagents':\n{status_line}"
        );

        app.interaction.status_notice =
            Some("Very long status notice that must clamp cleanly on narrow screens".to_string());
        let screen_notice = render_screen(&mut app, width, 24);
        let status_line_notice = screen_notice.lines().last().unwrap_or("");
        assert!(
            status_line_notice.contains("3 active subagents"),
            "width={width} with long notice must preserve '3 active subagents':\n{status_line_notice}"
        );
    }
}

#[test]
fn mf3_settings_confirm_different_preset_and_apply_theme_clear_disk_overrides() {
    let mut overrides = BTreeMap::new();
    overrides.insert("user_text".to_string(), "#a6e3a1".to_string());
    overrides.insert("inline_code".to_string(), "#ff00aa".to_string());

    let mut app = App::new();
    app.apply_preferences(&UserPreferencesSnapshot {
        theme: Some("nord".to_string()),
        theme_overrides: overrides.clone(),
        ..Default::default()
    });
    app.pending_actions.clear();

    // Confirming a different preset queues SaveThemePreference AND SaveThemeColorOverride { value: None } for each cleared key
    app.open_theme_picker();
    app.handle_key_event(key(KeyCode::Down));
    assert_ne!(app.ui_prefs.theme_preset, ThemePreset::Nord);
    app.handle_key_event(key(KeyCode::Enter));
    assert!(app.ui_prefs.theme_overrides.is_empty());
    let actions: Vec<AppAction> = app.pending_actions.drain(..).collect();
    assert!(actions
        .iter()
        .any(|a| matches!(a, AppAction::SaveThemePreference { .. })));
    for token in ["user_text", "inline_code"] {
        assert!(
            actions.iter().any(|a| matches!(
                a,
                AppAction::SaveThemeColorOverride { token: t, value: None } if t == token
            )),
            "expected SaveThemeColorOverride({token}, None) in {actions:?}"
        );
    }

    // apply_theme_by_name also clears disk overrides cleanly
    app.apply_preferences(&UserPreferencesSnapshot {
        theme: Some("nord".to_string()),
        theme_overrides: overrides,
        ..Default::default()
    });
    app.pending_actions.clear();
    app.apply_theme_by_name("dracula");
    assert!(app.ui_prefs.theme_overrides.is_empty());
    let by_name_actions: Vec<AppAction> = app.pending_actions.drain(..).collect();
    assert_eq!(
        by_name_actions.first(),
        Some(&AppAction::SaveThemePreference {
            theme: "dracula".to_string(),
        })
    );
    for token in ["user_text", "inline_code"] {
        assert!(
            by_name_actions.iter().any(|a| matches!(
                a,
                AppAction::SaveThemeColorOverride { token: t, value: None } if t == token
            )),
            "expected SaveThemeColorOverride({token}, None) in {by_name_actions:?}"
        );
    }
}

#[test]
fn mf4_set_focus_away_from_tree_clears_stale_sub_inputs() {
    let mut app = build_multi_kind_app();
    app.switch_thread("a1");
    app.set_focus(FocusedPane::Tree);
    app.open_command_palette("");
    app.worktree_panel.worktree_filter_active = true;
    app.interaction.transcript_search.editing = true;

    app.set_focus(FocusedPane::Composer);
    assert_eq!(app.focused_pane(), FocusedPane::Composer);
    assert!(!app.is_palette_active());
    assert!(!app.worktree_panel.worktree_filter_active);
    assert!(!app.interaction.transcript_search.editing);

    app.switch_thread("t1");
    app.set_focus(FocusedPane::Tree);
    app.open_command_palette("");
    app.worktree_panel.worktree_filter_active = true;
    app.interaction.transcript_search.editing = true;

    app.set_focus(FocusedPane::Terminal);
    assert_eq!(app.focused_pane(), FocusedPane::Terminal);
    assert!(!app.is_palette_active());
    assert!(!app.worktree_panel.worktree_filter_active);
    assert!(!app.interaction.transcript_search.editing);
}

#[test]
fn mf5_mouse_wheel_over_previewed_group_or_agent_does_not_scroll_active_terminal() {
    let mut app = build_multi_kind_app();
    app.thread_store.thread_transcripts.insert(
        "a1".to_string(),
        (0..60)
            .map(|i| format!("Line {i}"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    app.switch_thread("t1");
    app.set_focus(FocusedPane::Tree);

    // Select Group g1 in tree so right pane previews Group Overview while t1 is active
    let g1_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, grein_tui::ui::tree::TreeNode::Thread(t) if t.id == "g1"))
        .unwrap();
    app.thread_store.tree.select_index(g1_idx);
    let _ = render_screen(&mut app, 110, 26);
    let right_inner = app.interaction.pane_rects.right_inner.expect("right_inner");
    app.pending_actions.clear();

    assert!(app.handle_mouse_event(mouse_scroll(true, right_inner.x + 2, right_inner.y + 2)));
    assert!(
        !app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::PtyScroll { .. })),
        "wheel over Group Overview preview must not send PtyScroll: {:?}",
        app.pending_actions
    );

    // Select Agent a1 in tree so right pane previews Agent transcript while t1 is active
    let a1_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, grein_tui::ui::tree::TreeNode::Thread(t) if t.id == "a1"))
        .unwrap();
    app.thread_store.tree.select_index(a1_idx);
    let _ = render_screen(&mut app, 110, 26);
    let right_inner = app.interaction.pane_rects.right_inner.expect("right_inner");
    app.pending_actions.clear();

    assert!(app.handle_mouse_event(mouse_scroll(true, right_inner.x + 2, right_inner.y + 2)));
    assert!(
        !app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::PtyScroll { .. })),
        "wheel over Agent preview must not send PtyScroll: {:?}",
        app.pending_actions
    );

    // Select Terminal t1 itself -> wheel over right pane sends PtyScroll for t1
    let t1_idx = app
        .thread_store
        .tree
        .nodes
        .iter()
        .position(|n| matches!(n, grein_tui::ui::tree::TreeNode::Thread(t) if t.id == "t1"))
        .unwrap();
    app.thread_store.tree.select_index(t1_idx);
    let _ = render_screen(&mut app, 110, 26);
    let right_inner = app.interaction.pane_rects.right_inner.expect("right_inner");
    app.pending_actions.clear();

    assert!(app.handle_mouse_event(mouse_scroll(true, right_inner.x + 2, right_inner.y + 2)));
    assert!(
        app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::PtyScroll { thread_id, .. } if thread_id == "t1")),
        "wheel over Terminal right pane must send PtyScroll for t1: {:?}",
        app.pending_actions
    );
}

#[test]
fn mf6_worktree_n_on_active_group_does_not_switch_focus_to_composer_prematurely() {
    let mut app = build_multi_kind_app();
    app.worktree_panel.worktrees = vec![WorktreeEntry {
        path: "/repo/wt-auth".to_string(),
        repo_root: "/repo".to_string(),
        repo_name: "repo".to_string(),
        branch: Some("feat/auth".to_string()),
        head_short: Some("abc1234".to_string()),
        is_primary: false,
        is_detached: false,
        is_grein_managed: true,
        dirty_count: 0,
        added_lines: 0,
        deleted_lines: 0,
        attached_thread_ids: Vec::new(),
    }];
    app.switch_thread("g1");
    app.set_focus(FocusedPane::Tree);
    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    app.worktree_panel.worktree_selected_idx = 1; // WorktreeRow::Entry (row 0 is RepoHeader)
    app.pending_actions.clear();

    assert!(app.handle_key_event(key(KeyCode::Char('n'))));
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Grein);
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    assert_eq!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateRoot {
            title: None,
            cwd: Some("/repo/wt-auth".to_string()),
        })
    );

    // Once CreateRoot resolves with ThreadCreated, focus switches cleanly to Composer
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadCreated {
            thread: grein_tui::engine_port::HydratedThread {
                id: "new-root".to_string(),
                title: "New Root".to_string(),
                custom_name: None,
                agent_provider: None,
                turns: Vec::new(),
                ..grein_tui::engine_port::HydratedThread::default()
            },
        },
    );
    assert_eq!(app.active_thread_id(), "new-root");
    assert_eq!(app.focused_pane(), FocusedPane::Composer);
}
