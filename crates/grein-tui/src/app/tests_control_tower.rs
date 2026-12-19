use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::prefs::DISABLED_STAGE_VIEWS_KEY;
use grein_core::{ThreadKind, WorktreeDiffStat};
use ratatui::layout::Position;

use super::dopamine::UnreadBadge;
use super::permissions::{PendingPermission, PermissionUiMeta};
use super::tower_rows::{TowerFilter, TowerHitRow, TowerScope};
use super::*;
use crate::engine_port::{
    HydratedSession, HydratedThread, HydratedTurn, PermissionDecisionScope, PermissionOption,
    ThreadMeta, TuiEngineEvent,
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

    app.open_control_tower(TowerScope::Workspace);
    assert!(app.is_control_tower_visible());
    assert!(app.split.is_stage_focused());
    assert_eq!(app.interaction.focused_pane, FocusedPane::Transcript);
    assert!(app
        .pending_actions
        .iter()
        .any(|a| matches!(a, AppAction::FetchWorktreeDiffStats { thread_ids: None })));

    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)));
    assert!(!app.is_control_tower_visible());
    assert!(!app.should_quit);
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
    assert!(app.interaction.status_notice.as_deref().is_some_and(|n| n.contains("Hold a moment")));

    assert!(app.handle_key_control_tower(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)));
    assert!(app.modals.has_permission_for_thread("t2"));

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
    app.thread_store.thread_meta.insert("t2".to_string(), prod_meta);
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

    assert!(!app.interaction.stage_views.is_enabled(StageViewId::ControlTower));
    app.open_control_tower(TowerScope::Workspace);
    assert!(!app.is_control_tower_visible());
    assert!(app.interaction.status_notice.is_some());

    ui.insert(DISABLED_STAGE_VIEWS_KEY.to_string(), String::new());
    app.sync_stage_views_from_ui_prefs(&ui);
    assert!(app.interaction.stage_views.is_enabled(StageViewId::ControlTower));

    app.open_control_tower(TowerScope::Workspace);
    assert!(app.is_control_tower_visible());

    ui.insert(DISABLED_STAGE_VIEWS_KEY.to_string(), "control_tower".to_string());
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

    app.apply_control_tower_layout(
        0,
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
