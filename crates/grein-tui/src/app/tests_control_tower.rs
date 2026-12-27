use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use grein_core::prefs::DISABLED_STAGE_VIEWS_KEY;
use grein_core::{ThreadKind, WorktreeDiffStat};
use ratatui::layout::{Position, Rect};

use super::control_tower::format_tower_permission_preview;
use super::dopamine::UnreadBadge;
use super::permissions::{PendingPermission, PermissionUiMeta};
use super::tower_rows::{TowerFilter, TowerHitRow, TowerScope, DEFAULT_TOWER_RECENT_WINDOW_MS};
use super::*;
use crate::engine_port::{
    HydratedSession, HydratedThread, HydratedTurn, PermissionDecisionScope, PermissionOption,
    QueuedTurnSummary, ThreadMeta, TuiEngineEvent,
};
use crate::keymap::BindableAction;
use crate::runner::{apply_engine_event, apply_hydrated_session};
use crate::stage_views::StageViewId;

fn make_thread(id: &str, title: &str) -> ThreadItem {
    ThreadItem {
        id: id.to_string(),
        title: title.to_string(),
        custom_name: None,
        anchors: Vec::new(),
    }
}

fn make_meta(id: &str, kind: ThreadKind, parent: Option<&str>) -> ThreadMeta {
    ThreadMeta {
        thread_id: id.to_string(),
        parent_thread_id: parent.map(str::to_string),
        kind,
        ..ThreadMeta::default()
    }
}

fn make_bg_permission(request_id: &str, thread_id: &str, command: &str) -> PendingPermission {
    PendingPermission {
        request_id: request_id.to_string(),
        description: format!("bash: {command}"),
        thread_id: Some(thread_id.to_string()),
        tool_name: Some("bash".to_string()),
        options: vec![
            PermissionOption {
                option_id: "opt-once".to_string(),
                name: "Allow once".to_string(),
                kind: "allow_once".to_string(),
            },
            PermissionOption {
                option_id: "opt-always".to_string(),
                name: "Allow always".to_string(),
                kind: "allow_always".to_string(),
            },
            PermissionOption {
                option_id: "opt-deny".to_string(),
                name: "Deny".to_string(),
                kind: "reject_once".to_string(),
            },
        ],
        selected_idx: 0,
    }
}

#[test]
fn split_exit_control_tower_restores_focus_and_q_does_not_quit() {
    let mut app = App::new();
    app.thread_store.threads = vec![make_thread("t1", "Alpha"), make_thread("t2", "Beta")];
    app.thread_store
        .thread_meta
        .insert("t1".to_string(), make_meta("t1", ThreadKind::Agent, None));
    app.thread_store
        .thread_meta
        .insert("t2".to_string(), make_meta("t2", ThreadKind::Agent, None));
    app.thread_store.active_thread_id = "t1".to_string();
    app.split.pin_next_available("t2").expect("pin t2");
    app.split.sync_active_selection("t1");
    let pinned_slot = app.split.slot_for_thread("t2").expect("t2 slot");
    assert!(app.split.focus_slot(pinned_slot));
    app.interaction.focused_pane = FocusedPane::Composer;

    app.open_control_tower(TowerScope::Workspace);
    assert!(app.is_control_tower_visible());
    assert_eq!(app.split.focused_pane, pinned_slot);
    assert_eq!(app.interaction.focused_pane, FocusedPane::Composer);
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::FetchWorktreeDiffStats { thread_ids: None })));

    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)));
    assert!(!app.is_control_tower_visible());
    assert!(!app.should_quit);
    assert_eq!(app.split.focused_pane, pinned_slot);
    assert_eq!(app.interaction.focused_pane, FocusedPane::Composer);

    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)));
    assert!(!app.should_quit);
    assert_eq!(app.composer.input_buffer, "q");
}

#[test]
fn background_deferred_permission_y_a_n_and_300ms_grace() {
    let mut app = App::new();
    app.thread_store.threads = vec![make_thread("t1", "Active"), make_thread("t2", "Worker")];
    app.thread_store
        .thread_meta
        .insert("t1".to_string(), make_meta("t1", ThreadKind::Agent, None));
    app.thread_store
        .thread_meta
        .insert("t2".to_string(), make_meta("t2", ThreadKind::Agent, None));
    app.thread_store.active_thread_id = "t1".to_string();

    app.push_permission_with_meta(
        make_bg_permission("req-1", "t2", "cargo test"),
        PermissionUiMeta::default(),
    );
    assert_eq!(app.modals.deferred_permission_count(), 1);
    assert_eq!(
        app.dopamine.unread_badges.get("t2").copied(),
        Some(UnreadBadge::Attention)
    );

    app.open_control_tower(TowerScope::Workspace);
    assert_eq!(
        app.interaction
            .control_tower
            .as_ref()
            .and_then(|t| t.selected_thread_id.as_deref()),
        Some("t2")
    );

    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)));
    assert!(app.modals.has_permission_for_thread("t2"));
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("Hold a moment")));

    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)));
    assert!(app.modals.has_permission_for_thread("t2"));

    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE)));
    assert!(app.modals.has_permission_for_thread("t2"));
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("Hold a moment")));

    app.expire_tower_selection_grace_for_test();
    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE)));
    assert!(!app.modals.has_permission_for_thread("t2"));
    assert_eq!(app.dopamine.unread_badges.get("t2"), None);
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::ResolvePermissionDecision(p) if p.request_id == "req-1" && !p.allow
    )));
    app.pending_actions.clear();

    app.push_permission_with_meta(
        make_bg_permission("req-2", "t2", "git status"),
        PermissionUiMeta::default(),
    );
    app.expire_tower_selection_grace_for_test();
    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)));
    assert!(!app.modals.has_permission_for_thread("t2"));
    assert_eq!(app.dopamine.unread_badges.get("t2"), None);
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::ResolvePermissionDecision(p)
            if p.request_id == "req-2" && p.allow && p.scope == Some(PermissionDecisionScope::Always)
    )));
    app.pending_actions.clear();

    app.push_permission_with_meta(
        make_bg_permission("req-3", "t2", "ls -la"),
        PermissionUiMeta::default(),
    );
    app.expire_tower_selection_grace_for_test();
    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)));
    assert!(!app.modals.has_permission_for_thread("t2"));
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::ResolvePermissionDecision(p)
            if p.request_id == "req-3" && p.allow && p.scope == Some(PermissionDecisionScope::Once)
    )));
}

#[test]
fn protected_profile_two_step_arming_and_esc_disarm() {
    let mut app = App::new();
    app.thread_store.threads = vec![make_thread("t1", "Active"), make_thread("t2", "Prod")];
    app.thread_store
        .thread_meta
        .insert("t1".to_string(), make_meta("t1", ThreadKind::Agent, None));
    let mut prod_meta = make_meta("t2", ThreadKind::Agent, None);
    prod_meta.profile_badge = Some("prod".to_string());
    prod_meta.profile_prompt_on_enter = true;
    app.thread_store
        .thread_meta
        .insert("t2".to_string(), prod_meta);
    app.thread_store.active_thread_id = "t1".to_string();

    app.push_permission_with_meta(
        make_bg_permission("req-prod", "t2", "kubectl apply"),
        PermissionUiMeta::default(),
    );
    app.open_control_tower(TowerScope::Workspace);
    app.expire_tower_selection_grace_for_test();
    app.pending_actions.clear();

    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)));
    assert!(app
        .interaction
        .control_tower
        .as_ref()
        .and_then(|t| t.armed_protected_approval.as_ref())
        .is_some_and(|a| a.request_id == "req-prod" && a.thread_id == "t2"));
    assert!(app.modals.has_permission_for_thread("t2"));
    assert!(!app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::ResolvePermissionDecision(_))));

    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(app.is_control_tower_visible());
    assert!(app
        .interaction
        .control_tower
        .as_ref()
        .is_some_and(|t| t.armed_protected_approval.is_none()));
    assert!(app.modals.has_permission_for_thread("t2"));

    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)));
    assert!(app
        .interaction
        .control_tower
        .as_ref()
        .is_some_and(|t| t.armed_protected_approval.is_some()));
    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)));
    assert!(app
        .interaction
        .control_tower
        .as_ref()
        .is_some_and(|t| t.armed_protected_approval.is_none()));
    assert!(!app.modals.has_permission_for_thread("t2"));
    assert_eq!(app.dopamine.unread_badges.get("t2"), None);
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::ResolvePermissionDecision(p) if p.request_id == "req-prod" && p.allow
    )));
}

#[test]
fn apply_worktree_diff_stats_patches_metadata_without_changing_focus() {
    let mut app = App::new();
    app.thread_store.threads = vec![make_thread("t1", "Main"), make_thread("t2", "Feat")];
    app.thread_store
        .thread_meta
        .insert("t1".to_string(), make_meta("t1", ThreadKind::Agent, None));
    app.thread_store
        .thread_meta
        .insert("t2".to_string(), make_meta("t2", ThreadKind::Agent, None));
    app.thread_store.active_thread_id = "t1".to_string();
    app.interaction.focused_pane = FocusedPane::Composer;

    app.apply_worktree_diff_stats(vec![WorktreeDiffStat {
        thread_id: "t2".to_string(),
        branch: Some("feature/v018".to_string()),
        files_changed: 3,
        insertions: 42,
        deletions: 7,
        dirty: true,
    }]);

    let meta = app.thread_store.thread_meta.get("t2").expect("t2 meta");
    assert_eq!(meta.git_branch.as_deref(), Some("feature/v018"));
    assert_eq!(meta.git_dirty, 3);
    assert_eq!(meta.git_added, 42);
    assert_eq!(meta.git_deleted, 7);
    assert_eq!(app.thread_store.active_thread_id, "t1");
    assert_eq!(app.interaction.focused_pane, FocusedPane::Composer);
}

#[test]
fn stage_view_registry_disabled_tower_blocks_opening_and_exits_when_disabled() {
    let mut app = App::new();
    let mut ui = BTreeMap::new();
    ui.insert(DISABLED_STAGE_VIEWS_KEY.to_string(), "tower".to_string());
    app.sync_stage_views_from_ui_prefs(&ui);

    assert!(!app
        .interaction
        .stage_views
        .is_enabled(StageViewId::ControlTower));
    app.open_control_tower(TowerScope::Workspace);
    assert!(!app.is_control_tower_visible());
    assert!(app.interaction.status_notice.is_some());

    ui.insert(DISABLED_STAGE_VIEWS_KEY.to_string(), String::new());
    app.sync_stage_views_from_ui_prefs(&ui);
    assert!(app
        .interaction
        .stage_views
        .is_enabled(StageViewId::ControlTower));

    app.open_control_tower(TowerScope::Workspace);
    assert!(app.is_control_tower_visible());

    ui.insert(
        DISABLED_STAGE_VIEWS_KEY.to_string(),
        "control_tower".to_string(),
    );
    app.sync_stage_views_from_ui_prefs(&ui);
    assert!(!app.is_control_tower_visible());
}

#[test]
fn turn_completed_and_cancelled_accumulate_thread_billed_tokens() {
    let mut app = App::new();
    app.thread_store.threads = vec![make_thread("t1", "Alpha")];
    app.thread_store.active_thread_id = "t1".to_string();

    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t1".to_string(),
            billed_tokens: Some(120),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCancelled {
            thread_id: "t1".to_string(),
            stop_reason: None,
            billed_tokens: Some(45),
        },
    );
    assert_eq!(app.thread_store.thread_billed_tokens.get("t1"), Some(&165));

    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t2".to_string(),
            threads: vec![HydratedThread {
                id: "t2".to_string(),
                title: "Beta".to_string(),
                turns: vec![HydratedTurn {
                    id: "u1".to_string(),
                    role: "user".to_string(),
                    content: "hi".to_string(),
                }],
                ..HydratedThread::default()
            }],
        },
    );
    assert_eq!(app.thread_store.thread_billed_tokens.get("t1"), None);
}

#[test]
fn command_keybind_and_mouse_double_click_integrate_cleanly() {
    let mut app = App::new();
    app.thread_store.threads = vec![make_thread("t1", "One"), make_thread("t2", "Two")];
    app.thread_store
        .thread_meta
        .insert("t1".to_string(), make_meta("t1", ThreadKind::Agent, None));
    app.thread_store
        .thread_meta
        .insert("t2".to_string(), make_meta("t2", ThreadKind::Agent, None));
    app.thread_store.active_thread_id = "t1".to_string();

    assert_eq!(
        BindableAction::from_str("tower"),
        Some(BindableAction::ToggleTower)
    );
    assert!(app.execute_slash_command("/tower attention", false));
    assert!(app.is_control_tower_visible());
    assert_eq!(
        app.interaction.control_tower.as_ref().map(|t| t.filter),
        Some(TowerFilter::Attention)
    );

    assert!(app.execute_slash_command("/tower close", false));
    assert!(!app.is_control_tower_visible());

    assert!(app.handle_key_event(KeyEvent::new(
        KeyCode::Char('g'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT
    )));
    assert!(app.is_control_tower_visible());
    app.touch_thread_activity("t1");
    app.touch_thread_activity("t2");

    app.apply_control_tower_layout(
        Some(0),
        0,
        vec![
            TowerHitRow {
                screen_y: 4,
                thread_id: "t1".to_string(),
            },
            TowerHitRow {
                screen_y: 5,
                thread_id: "t2".to_string(),
            },
        ],
    );
    assert!(app.handle_control_tower_press(Position::new(10, 5)));
    assert_eq!(
        app.interaction
            .control_tower
            .as_ref()
            .and_then(|t| t.selected_thread_id.as_deref()),
        Some("t2")
    );
    assert_eq!(app.thread_store.active_thread_id, "t1");

    assert!(app.handle_control_tower_press(Position::new(10, 5)));
    assert_eq!(app.thread_store.active_thread_id, "t2");
    assert!(!app.is_control_tower_visible());
}

#[test]
fn permission_preview_handles_multibyte_utf8_across_tool_len_boundary() {
    assert_eq!(
        format_tower_permission_preview("日本語テスト", Some("bash")),
        "日本語テスト"
    );
    assert_eq!(
        format_tower_permission_preview("a🦀: echo hi", Some("bash")),
        "a🦀: echo hi"
    );
    assert_eq!(
        format_tower_permission_preview("bash: 日本語\nコマンド", Some("bash")),
        "日本語 コマンド"
    );
}

#[test]
fn deny_hits_grace_window_after_vanishing_row_rebinds_selection() {
    let mut app = App::new();
    app.thread_store.threads = vec![
        make_thread("t1", "Main"),
        make_thread("t2", "Alpha"),
        make_thread("t3", "Beta"),
    ];
    for id in ["t1", "t2", "t3"] {
        app.thread_store
            .thread_meta
            .insert(id.to_string(), make_meta(id, ThreadKind::Agent, None));
    }
    app.thread_store.active_thread_id = "t1".to_string();
    app.push_permission_with_meta(
        make_bg_permission("req-2", "t2", "cargo check"),
        PermissionUiMeta::default(),
    );
    app.push_permission_with_meta(
        make_bg_permission("req-3", "t3", "rm -rf build"),
        PermissionUiMeta::default(),
    );

    app.open_control_tower(TowerScope::Workspace);
    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE)));
    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE)));
    assert_eq!(
        app.interaction
            .control_tower
            .as_ref()
            .and_then(|t| t.selected_thread_id.as_deref()),
        Some("t2")
    );
    app.expire_tower_selection_grace_for_test();

    // Resolving t2's permission causes t2 to leave attention rank and rebinds selection to t3.
    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)));
    assert_eq!(
        app.interaction
            .control_tower
            .as_ref()
            .and_then(|t| t.selected_thread_id.as_deref()),
        Some("t3")
    );
    app.pending_actions.clear();

    // Immediate 'n' must hit the 300ms grace guard and NOT deny t3's newly rebound permission.
    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE)));
    assert!(app.modals.has_permission_for_thread("t3"));
    assert!(app.pending_actions.is_empty());
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.contains("Hold a moment")));

    app.expire_tower_selection_grace_for_test();
    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE)));
    assert!(!app.modals.has_permission_for_thread("t3"));
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::ResolvePermissionDecision(p) if p.request_id == "req-3" && !p.allow
    )));
}

#[test]
fn optimistic_child_inherits_protected_root_profile_and_triggers_two_step_arming() {
    let mut app = App::new();
    app.thread_store.threads = vec![
        make_thread("r-prod", "Prod Root"),
        make_thread("c-opt", "Optimistic Child"),
    ];
    let mut root_meta = make_meta("r-prod", ThreadKind::Group, None);
    root_meta.profile_id = Some("prod".to_string());
    root_meta.profile_badge = Some("PROD".to_string());
    root_meta.profile_badge_tone = Some("error".to_string());
    root_meta.profile_prompt_on_enter = true;
    app.thread_store
        .thread_meta
        .insert("r-prod".to_string(), root_meta);
    app.thread_store.thread_meta.insert(
        "c-opt".to_string(),
        make_meta("c-opt", ThreadKind::Agent, Some("r-prod")),
    );
    app.thread_store.active_thread_id = "c-opt".to_string();

    app.push_permission_with_meta(
        make_bg_permission("req-child", "c-opt", "kubectl delete pod"),
        PermissionUiMeta::default(),
    );

    let snapshot = app.build_current_tower_snapshot(&TowerScope::Workspace, TowerFilter::All);
    assert_eq!(snapshot.rows.len(), 1);
    assert_eq!(snapshot.rows[0].thread_id, "c-opt");
    assert_eq!(snapshot.rows[0].profile_badge.as_deref(), Some("PROD"));
    assert!(snapshot.rows[0].profile_prompt_on_enter);

    app.open_control_tower(TowerScope::Workspace);
    app.expire_tower_selection_grace_for_test();
    app.pending_actions.clear();

    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)));
    assert!(app
        .interaction
        .control_tower
        .as_ref()
        .and_then(|t| t.armed_protected_approval.as_ref())
        .is_some_and(|a| a.request_id == "req-child" && a.thread_id == "c-opt"));
    assert!(app.pending_actions.is_empty());

    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)));
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::ResolvePermissionDecision(p) if p.request_id == "req-child" && p.allow
    )));
}

#[test]
fn diff_shortcut_aligns_tree_cursor_and_preserves_target_thread() {
    let mut app = App::new();
    app.thread_store.threads = vec![
        make_thread("t1", "Wrong Cursor"),
        make_thread("t2", "Target"),
    ];
    let mut m1 = make_meta("t1", ThreadKind::Agent, None);
    m1.cwd = Some("/tmp/wt-1".to_string());
    m1.git_branch = Some("feat/one".to_string());
    let mut m2 = make_meta("t2", ThreadKind::Agent, None);
    m2.cwd = Some("/tmp/wt-2".to_string());
    m2.git_branch = Some("feat/two".to_string());
    app.thread_store.thread_meta.insert("t1".to_string(), m1);
    app.thread_store.thread_meta.insert("t2".to_string(), m2);
    app.thread_store.active_thread_id = "t2".to_string();
    crate::runner::rebuild_tree_nodes(&mut app);
    app.thread_store.tree.select_index(0);
    assert_eq!(app.selected_tree_thread_info().0, "t1");

    app.touch_thread_activity("t1");
    app.touch_thread_activity("t2");
    app.open_control_tower(TowerScope::Workspace);
    app.pending_actions.clear();

    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE)));
    assert_eq!(app.thread_store.active_thread_id, "t2");
    assert_eq!(app.selected_tree_thread_info().0, "t2");
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Worktrees);
    assert_eq!(
        app.worktree_panel.worktree_diff_path.as_deref(),
        Some("/tmp/wt-2")
    );
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::FetchWorktreeDiff { path } if path == "/tmp/wt-2"
    )));
}

#[test]
fn hidden_layout_preserves_state_and_tree_wheel_scroll_resets_tower() {
    let mut app = App::new();
    app.thread_store.threads = vec![make_thread("t1", "Alpha"), make_thread("t2", "Beta")];
    app.thread_store
        .thread_meta
        .insert("t1".to_string(), make_meta("t1", ThreadKind::Agent, None));
    app.thread_store
        .thread_meta
        .insert("t2".to_string(), make_meta("t2", ThreadKind::Agent, None));
    app.thread_store.active_thread_id = "t1".to_string();
    crate::runner::rebuild_tree_nodes(&mut app);

    app.open_control_tower(TowerScope::Workspace);
    app.apply_control_tower_layout(
        Some(8),
        5,
        vec![TowerHitRow {
            screen_y: 4,
            thread_id: "t1".to_string(),
        }],
    );

    // Hidden frame (None max_scroll) must preserve scroll_y, max_scroll, and hit_map.
    app.apply_control_tower_layout(None, 0, Vec::new());
    let tower = app.interaction.control_tower.as_ref().expect("tower state");
    assert_eq!(tower.max_scroll, 8);
    assert_eq!(tower.scroll_y, 5);
    assert_eq!(tower.hit_map.len(), 1);

    // Scrolling mouse wheel while Control Tower modal is open scrolls the modal instead of the tree.
    app.interaction.focused_pane = FocusedPane::Tree;
    app.thread_store.tree.select_index(0);
    app.interaction.pane_rects.tree_inner = Some(Rect::new(0, 0, 30, 20));
    app.interaction.pane_rects.right_inner = Some(Rect::new(32, 0, 60, 20));
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 5,
        row: 2,
        modifiers: KeyModifiers::NONE,
    }));
    let tower_after_scroll = app
        .interaction
        .control_tower
        .as_ref()
        .expect("tower modal stays open on wheel scroll");
    assert_eq!(tower_after_scroll.scroll_y, 8);
}

#[test]
fn outside_click_dismisses_control_tower_without_disturbing_panes() {
    let mut app = App::new();
    app.thread_store.threads = vec![make_thread("t1", "Alpha"), make_thread("t2", "Beta")];
    app.thread_store
        .thread_meta
        .insert("t1".to_string(), make_meta("t1", ThreadKind::Agent, None));
    app.thread_store
        .thread_meta
        .insert("t2".to_string(), make_meta("t2", ThreadKind::Agent, None));
    app.thread_store.active_thread_id = "t1".to_string();
    app.split.pin_next_available("t2").expect("pin t2");
    app.split.sync_active_selection("t1");
    let pinned_slot = app.split.slot_for_thread("t2").expect("t2 slot");
    assert!(app.split.focus_slot(pinned_slot));
    app.interaction.focused_pane = FocusedPane::Composer;
    app.interaction.last_frame_area = Some(Rect::new(0, 0, 120, 32));
    app.interaction.pane_rects.tree_inner = Some(Rect::new(0, 0, 28, 30));

    app.open_control_tower(TowerScope::Workspace);
    assert!(app.is_control_tower_visible());

    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(!app.is_control_tower_visible());
    assert_eq!(app.split.focused_pane, pinned_slot);
    assert_eq!(app.interaction.focused_pane, FocusedPane::Composer);
    assert_eq!(app.thread_store.active_thread_id, "t1");

    app.interaction.focused_pane = FocusedPane::Tree;
    app.open_control_tower(TowerScope::Workspace);
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(!app.is_control_tower_visible());
    assert_eq!(app.interaction.focused_pane, FocusedPane::Tree);
}

#[test]
fn cancel_key_in_tower_records_cancelling_pauses_queue_and_notifies() {
    let mut app = App::new();
    app.thread_store.threads = vec![make_thread("t1", "Main"), make_thread("t2", "Worker")];
    app.thread_store
        .thread_meta
        .insert("t1".to_string(), make_meta("t1", ThreadKind::Agent, None));
    app.thread_store
        .thread_meta
        .insert("t2".to_string(), make_meta("t2", ThreadKind::Agent, None));
    app.thread_store.active_thread_id = "t1".to_string();
    app.thread_store
        .thread_statuses
        .insert("t2".to_string(), "streaming".to_string());
    app.thread_store.thread_queued_turns.insert(
        "t2".to_string(),
        vec![QueuedTurnSummary {
            queue_id: "q-1".to_string(),
            content: "follow up".to_string(),
            ..QueuedTurnSummary::default()
        }],
    );

    app.open_control_tower(TowerScope::Workspace);
    app.pending_actions.clear();
    assert_eq!(
        app.interaction
            .control_tower
            .as_ref()
            .and_then(|t| t.selected_thread_id.as_deref()),
        Some("t2")
    );

    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)));
    assert!(app.thread_store.cancelling_threads.contains_key("t2"));
    assert!(app.thread_store.thread_queue_paused.contains("t2"));
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|n| n.starts_with("Cancelling [")));
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::CancelTurn { thread_id } if thread_id == "t2"
    )));
}

#[test]
fn recent_filter_is_default_cycles_and_tracks_monotonic_activity() {
    let mut app = App::new();
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("unix epoch")
        .as_millis() as u64;

    app.touch_thread_activity_at("", now_ms);
    assert!(!app.interaction.thread_last_activity_ms.contains_key(""));

    app.touch_thread_activity_at("t-recent", now_ms);
    app.touch_thread_activity_at("t-recent", now_ms.saturating_sub(60_000));
    assert_eq!(
        app.interaction.thread_last_activity_ms.get("t-recent"),
        Some(&now_ms)
    );

    app.thread_store.threads = vec![
        make_thread("t-never", "Never Touched"),
        make_thread("t-old", "Old Idle"),
        make_thread("t-recent", "Recent Idle"),
        make_thread("t-active", "Active Worker"),
        make_thread("t-err", "Error Worker"),
        make_thread("t-attn", "Attn Worker"),
        make_thread("t-queued", "Queued Worker"),
    ];
    for id in [
        "t-never", "t-old", "t-recent", "t-active", "t-err", "t-attn", "t-queued",
    ] {
        app.thread_store
            .thread_meta
            .insert(id.to_string(), make_meta(id, ThreadKind::Agent, None));
    }
    app.thread_store.active_thread_id = "t-never".to_string();
    app.touch_thread_activity_at(
        "t-old",
        now_ms.saturating_sub(DEFAULT_TOWER_RECENT_WINDOW_MS + 10_000),
    );
    app.touch_thread_activity_at("t-recent", now_ms.saturating_sub(10_000));
    app.thread_store
        .thread_statuses
        .insert("t-active".to_string(), "streaming".to_string());
    app.thread_store
        .thread_statuses
        .insert("t-err".to_string(), "error".to_string());
    app.push_permission_with_meta(
        make_bg_permission("req-attn", "t-attn", "cargo test"),
        PermissionUiMeta::default(),
    );
    app.thread_store.thread_queued_turns.insert(
        "t-queued".to_string(),
        vec![QueuedTurnSummary {
            queue_id: "q-1".to_string(),
            content: "next".to_string(),
            ..QueuedTurnSummary::default()
        }],
    );

    app.open_control_tower(TowerScope::Workspace);
    assert_eq!(
        app.interaction.control_tower.as_ref().map(|t| t.filter),
        Some(TowerFilter::Recent)
    );

    let recent_snap = app.build_current_tower_snapshot(&TowerScope::Workspace, TowerFilter::Recent);
    let ids: Vec<&str> = recent_snap
        .rows
        .iter()
        .map(|r| r.thread_id.as_str())
        .collect();
    assert!(ids.contains(&"t-recent"));
    assert!(ids.contains(&"t-active"));
    assert!(ids.contains(&"t-err"));
    assert!(ids.contains(&"t-attn"));
    assert!(ids.contains(&"t-queued"));
    assert!(!ids.contains(&"t-old"));
    assert!(!ids.contains(&"t-never"));
    assert_eq!(recent_snap.hidden_quiet_count, 2);

    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE)));
    assert_eq!(
        app.interaction.control_tower.as_ref().map(|t| t.filter),
        Some(TowerFilter::All)
    );
    let all_snap = app.build_current_tower_snapshot(&TowerScope::Workspace, TowerFilter::All);
    assert_eq!(all_snap.rows.len(), 7);
    assert_eq!(all_snap.hidden_quiet_count, 0);

    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE)));
    assert_eq!(
        app.interaction.control_tower.as_ref().map(|t| t.filter),
        Some(TowerFilter::Attention)
    );
    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE)));
    assert_eq!(
        app.interaction.control_tower.as_ref().map(|t| t.filter),
        Some(TowerFilter::Active)
    );

    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE)));
    assert_eq!(
        app.interaction.control_tower.as_ref().map(|t| t.filter),
        Some(TowerFilter::Recent)
    );
}
