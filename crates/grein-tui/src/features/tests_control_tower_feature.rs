use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

use crate::app::tower_rows::{
    TowerFilter, TowerHitRow, TowerPendingPermissionPreview, TowerPhaseTone, TowerRow, TowerScope,
    TowerSnapshot,
};
use crate::app::AppAction;
use crate::engine_port::PermissionDecisionScope;
use crate::keymap::Keymap;
use crate::theme::ThemePalette;

use super::control_tower::{ControlTowerFeature, CONTROL_TOWER_DESCRIPTOR};
use super::host::FeatureHost;
use super::keybinds::verify_descriptor_collisions;
use super::spi::{
    FeatureId, FeatureKind, HostEffect, HostView, KeyScope, NoticeKind, StageFeatureComponent,
};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl_key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::CONTROL)
}

fn host_view<'a>(
    theme: &'a ThemePalette,
    keymap: &'a Keymap,
    has_pane_selection: bool,
) -> HostView<'a> {
    HostView {
        active_thread_id: "t1",
        active_is_group: false,
        active_is_terminal: false,
        is_split: false,
        stage_focused: true,
        has_active_modal: false,
        has_pane_selection,
        has_copyable_selection: false,
        theme,
        keymap,
        half_page_lines: 10,
        full_page_lines: 20,
        last_frame_area: Some(Rect::new(0, 0, 100, 30)),
    }
}

fn make_row(id: &str, title: &str, tone: TowerPhaseTone, rank: u8, phase: &str) -> TowerRow {
    TowerRow {
        thread_id: id.to_string(),
        title: title.to_string(),
        branch: Some("main".to_string()),
        provider: Some("claude".to_string()),
        model: Some("sonnet".to_string()),
        is_terminal: false,
        profile_badge: None,
        profile_badge_tone: None,
        profile_prompt_on_enter: false,
        urgency_rank: rank,
        phase_label: phase.to_string(),
        phase_tone: tone,
        active_subagents: 0,
        queued_turns: 0,
        queue_paused: false,
        diff_added: 0,
        diff_deleted: 0,
        diff_dirty: 0,
        billed_tokens: 0,
        context_used: None,
        context_window: None,
        pending_permission: None,
        is_pinned: false,
        is_active: false,
        has_unread: false,
        is_recent: true,
    }
}

fn make_snapshot(rows: Vec<TowerRow>) -> TowerSnapshot {
    let mut attention_count = 0;
    let mut active_count = 0;
    let mut idle_count = 0;
    for r in &rows {
        match r.phase_tone {
            TowerPhaseTone::Attention | TowerPhaseTone::Error => attention_count += 1,
            TowerPhaseTone::Active => active_count += 1,
            TowerPhaseTone::Queued | TowerPhaseTone::Idle => idle_count += 1,
        }
    }
    TowerSnapshot {
        total_threads: rows.len(),
        rows,
        attention_count,
        active_count,
        idle_count,
        subagent_count: 0,
        queued_count: 0,
        hidden_quiet_count: 0,
    }
}

#[test]
fn descriptor_has_expected_metadata_commands_and_zero_collisions() {
    assert_eq!(CONTROL_TOWER_DESCRIPTOR.id, FeatureId::ControlTower);
    assert_eq!(CONTROL_TOWER_DESCRIPTOR.slug, "tower");
    assert_eq!(CONTROL_TOWER_DESCRIPTOR.name, "Control Tower");
    assert_eq!(CONTROL_TOWER_DESCRIPTOR.kind, FeatureKind::StageView);
    assert!(CONTROL_TOWER_DESCRIPTOR
        .commands
        .iter()
        .any(|c| c.name == "tower"
            && c.aliases.contains(&"fleet")
            && c.aliases.contains(&"dashboard")));
    for kb in CONTROL_TOWER_DESCRIPTOR.keybinds {
        assert_eq!(kb.scope, KeyScope::FeatureView(FeatureId::ControlTower));
    }
    assert!(verify_descriptor_collisions(&[&CONTROL_TOWER_DESCRIPTOR]).is_ok());

    let mut host = FeatureHost::new();
    host.register_stage(Box::new(ControlTowerFeature::new()))
        .expect("control tower stage registers cleanly");
    assert!(host.verify_keybinds().is_ok());
    assert_eq!(
        host.resolve_command("tower").map(|(d, _)| d.id),
        Some(FeatureId::ControlTower)
    );
    assert_eq!(
        host.resolve_command("/fleet").map(|(d, _)| d.id),
        Some(FeatureId::ControlTower)
    );
    assert_eq!(
        host.resolve_command(":dashboard").map(|(d, _)| d.id),
        Some(FeatureId::ControlTower)
    );
}

#[test]
fn filter_cycling_navigation_scroll_and_jump() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let view = host_view(&theme, &keymap, false);

    let r_attn = make_row("t-attn", "Attn", TowerPhaseTone::Attention, 0, "approve");
    let r_active = make_row("t-active", "Active", TowerPhaseTone::Active, 2, "running");
    let r_idle = make_row("t-idle", "Idle", TowerPhaseTone::Idle, 4, "idle");

    let mut feature = ControlTowerFeature::new();
    feature.set_snapshot(make_snapshot(vec![r_attn, r_active, r_idle]));
    feature.open(TowerScope::Workspace);
    assert!(feature.is_active());
    assert_eq!(
        feature.state().unwrap().selected_thread_id.as_deref(),
        Some("t-attn")
    );

    assert!(feature.on_key(key(KeyCode::Char('j')), &view).handled);
    assert_eq!(
        feature.state().unwrap().selected_thread_id.as_deref(),
        Some("t-active")
    );
    assert!(feature.on_key(key(KeyCode::End), &view).handled);
    assert_eq!(
        feature.state().unwrap().selected_thread_id.as_deref(),
        Some("t-idle")
    );
    assert!(feature.on_key(key(KeyCode::Home), &view).handled);
    assert_eq!(
        feature.state().unwrap().selected_thread_id.as_deref(),
        Some("t-attn")
    );
    assert!(feature.on_key(key(KeyCode::Down), &view).handled);
    assert!(feature.on_key(key(KeyCode::Up), &view).handled);
    assert_eq!(
        feature.state().unwrap().selected_thread_id.as_deref(),
        Some("t-attn")
    );

    feature.apply_layout(Some(6), 0, Vec::new());
    feature.on_key(key(KeyCode::PageDown), &view);
    assert_eq!(feature.state().unwrap().scroll_y, 6);
    feature.on_key(ctrl_key(KeyCode::Char('u')), &view);
    assert_eq!(feature.state().unwrap().scroll_y, 0);
    feature.on_key(ctrl_key(KeyCode::Char('f')), &view);
    assert_eq!(feature.state().unwrap().scroll_y, 6);
    feature.on_key(ctrl_key(KeyCode::Char('b')), &view);
    assert_eq!(feature.state().unwrap().scroll_y, 0);

    feature.on_key(key(KeyCode::Char('f')), &view);
    assert_eq!(feature.state().unwrap().filter, TowerFilter::All);
    assert_eq!(feature.snapshot().rows.len(), 3);

    feature.on_key(key(KeyCode::Char('f')), &view);
    assert_eq!(feature.state().unwrap().filter, TowerFilter::Attention);
    assert_eq!(feature.snapshot().rows.len(), 1);
    assert_eq!(
        feature.state().unwrap().selected_thread_id.as_deref(),
        Some("t-attn")
    );

    feature.on_key(key(KeyCode::Char('f')), &view);
    assert_eq!(feature.state().unwrap().filter, TowerFilter::Active);
    assert_eq!(feature.snapshot().rows.len(), 1);
    assert_eq!(
        feature.state().unwrap().selected_thread_id.as_deref(),
        Some("t-active")
    );

    let jump = feature.on_key(key(KeyCode::Enter), &view);
    assert!(jump.handled);
    assert!(jump
        .effects
        .contains(&HostEffect::SwitchThread("t-active".to_string())));

    let refresh = feature.on_key(key(KeyCode::Char('r')), &view);
    assert!(refresh.effects.contains(&HostEffect::QueueAction(
        AppAction::FetchWorktreeDiffStats { thread_ids: None }
    )));

    let cancel = feature.on_key(key(KeyCode::Char('x')), &view);
    assert!(cancel
        .effects
        .contains(&HostEffect::QueueAction(AppAction::CancelTurn {
            thread_id: "t-active".to_string()
        })));

    feature.set_thread_cwd("t-active", "/tmp/wt-active");
    let open_trace = feature.on_key(key(KeyCode::Char('t')), &view);
    assert!(open_trace
        .effects
        .contains(&HostEffect::SwitchThread("t-active".to_string())));
    assert!(open_trace.effects.contains(&HostEffect::CloseSelf));
    assert!(open_trace
        .effects
        .contains(&HostEffect::OpenFeature(FeatureId::TraceInspector)));
    assert!(!feature.is_active());

    let mut r_term = make_row("t-term", "Shell", TowerPhaseTone::Idle, 5, "idle");
    r_term.is_terminal = true;
    feature.set_snapshot(make_snapshot(vec![r_term]));
    feature.open(TowerScope::Workspace);
    let term_trace = feature.on_key(key(KeyCode::Char('t')), &view);
    assert!(term_trace.effects.iter().any(|e| matches!(
        e,
        HostEffect::ShowNotice { message, .. }
            if message.contains("Execution trace is only available for agent threads")
    )));
    assert!(feature.is_active());

    let open_diff = feature.on_key(key(KeyCode::Char('d')), &view);
    assert!(open_diff
        .effects
        .contains(&HostEffect::SwitchThread("t-term".to_string())));
    assert!(open_diff.effects.contains(&HostEffect::CloseSelf));
    assert!(!feature.is_active());

    let mut r_diff = make_row("t-diff", "Diff", TowerPhaseTone::Idle, 4, "idle");
    r_diff.branch = Some("feat/x".to_string());
    feature.set_snapshot(make_snapshot(vec![r_diff]));
    feature.set_thread_cwd("t-diff", "/tmp/wt-diff");
    feature.open(TowerScope::Workspace);
    let diff_with_cwd = feature.on_key(key(KeyCode::Char('d')), &view);
    assert!(diff_with_cwd
        .effects
        .contains(&HostEffect::SwitchThread("t-diff".to_string())));
    assert!(diff_with_cwd.effects.contains(&HostEffect::CloseSelf));
    assert!(diff_with_cwd.effects.contains(&HostEffect::QueueAction(
        AppAction::FetchWorktreeDiff {
            path: "/tmp/wt-diff".to_string()
        }
    )));
    assert!(!feature.is_active());
}

#[test]
fn protected_approval_grace_two_step_arm_confirm_disarm_and_vanish_rebind() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let view = host_view(&theme, &keymap, false);

    let mut prod = make_row(
        "t-prod",
        "Prod",
        TowerPhaseTone::Attention,
        0,
        "approve: bash",
    );
    prod.profile_badge = Some("PROD".to_string());
    prod.profile_prompt_on_enter = true;
    prod.pending_permission = Some(TowerPendingPermissionPreview {
        request_id: "req-prod".to_string(),
        tool_name: Some("bash".to_string()),
        command_preview: "kubectl apply".to_string(),
        option_count: 3,
    });

    let mut next = make_row(
        "t-next",
        "Next",
        TowerPhaseTone::Attention,
        0,
        "approve: bash",
    );
    next.pending_permission = Some(TowerPendingPermissionPreview {
        request_id: "req-next".to_string(),
        tool_name: Some("bash".to_string()),
        command_preview: "rm -rf build".to_string(),
        option_count: 3,
    });

    let mut feature = ControlTowerFeature::new();
    feature.set_snapshot(make_snapshot(vec![prod, next]));
    feature.open(TowerScope::Workspace);
    feature.on_key(key(KeyCode::Char('f')), &view);
    feature.on_key(key(KeyCode::Char('f')), &view);

    // Grace window blocks immediate approval.
    let grace_out = feature.on_key(key(KeyCode::Char('y')), &view);
    assert!(grace_out.effects.iter().any(|e| matches!(
        e,
        HostEffect::ShowNotice {
            kind: NoticeKind::Warning,
            message,
            ..
        } if message.contains("Hold a moment")
    )));
    assert!(feature.state().unwrap().armed_protected_approval.is_none());

    // After grace expires, first 'y' arms protected profile approval.
    feature.expire_selection_grace_for_test();
    let arm_out = feature.on_key(key(KeyCode::Char('y')), &view);
    assert!(feature
        .state()
        .unwrap()
        .armed_protected_approval
        .as_ref()
        .is_some_and(|a| a.request_id == "req-prod" && a.thread_id == "t-prod"));
    assert!(arm_out.effects.iter().any(|e| matches!(
        e,
        HostEffect::ShowNotice {
            kind: NoticeKind::Warning,
            message,
            ..
        } if message.contains("Armed [PROD]")
    )));
    assert!(!arm_out
        .effects
        .iter()
        .any(|e| matches!(e, HostEffect::QueueAction(_))));

    // Esc disarms without closing Control Tower.
    let disarm_out = feature.on_key(key(KeyCode::Esc), &view);
    assert!(feature.is_active());
    assert!(feature.state().unwrap().armed_protected_approval.is_none());
    assert!(!disarm_out
        .effects
        .iter()
        .any(|e| matches!(e, HostEffect::CloseSelf)));
    assert!(disarm_out.effects.iter().any(|e| matches!(
        e,
        HostEffect::ShowNotice {
            kind: NoticeKind::Info,
            message,
            ..
        } if message == "Approval disarmed"
    )));

    // Re-arm and confirm with second 'y'.
    feature.on_key(key(KeyCode::Char('y')), &view);
    let confirm_out = feature.on_key(key(KeyCode::Char('y')), &view);
    assert!(feature.state().unwrap().armed_protected_approval.is_none());
    assert!(confirm_out.effects.iter().any(|e| matches!(
        e,
        HostEffect::QueueAction(AppAction::ResolvePermissionDecision(p))
            if p.request_id == "req-prod"
                && p.allow
                && p.scope == Some(PermissionDecisionScope::Once)
    )));

    // t-prod left Attention filter and selection rebound to t-next with fresh grace window.
    assert_eq!(
        feature.state().unwrap().selected_thread_id.as_deref(),
        Some("t-next")
    );
    let rebound_deny = feature.on_key(key(KeyCode::Char('n')), &view);
    assert!(!rebound_deny
        .effects
        .iter()
        .any(|e| matches!(e, HostEffect::QueueAction(_))));

    feature.expire_selection_grace_for_test();
    let deny_out = feature.on_key(key(KeyCode::Char('n')), &view);
    assert!(deny_out.effects.iter().any(|e| matches!(
        e,
        HostEffect::QueueAction(AppAction::ResolvePermissionDecision(p))
            if p.request_id == "req-next" && !p.allow
    )));
}

#[test]
fn esc_cascade_mouse_click_double_click_render_and_host_close() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let view_no_sel = host_view(&theme, &keymap, false);
    let view_with_sel = host_view(&theme, &keymap, true);

    let r1 = make_row("t1", "Alpha", TowerPhaseTone::Idle, 4, "idle");
    let r2 = make_row("t2", "Beta", TowerPhaseTone::Active, 2, "thinking");

    let mut feature = ControlTowerFeature::new();
    feature.set_snapshot(make_snapshot(vec![r1, r2]));
    feature.set_group_scope_id(Some("grp-1".to_string()));
    feature.set_group_label(Some("Backend".to_string()));
    feature.open(TowerScope::Workspace);

    let backend = TestBackend::new(96, 20);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let area = f.area();
            feature.render(f, area, &view_no_sel);
        })
        .unwrap();
    assert!(!feature.state().unwrap().hit_map.is_empty());

    // Scope toggle 'g': Workspace -> Group -> Workspace
    feature.on_key(key(KeyCode::Char('g')), &view_no_sel);
    assert_eq!(
        feature.state().unwrap().scope,
        TowerScope::Group("grp-1".to_string())
    );
    feature.on_key(key(KeyCode::Char('g')), &view_no_sel);
    assert_eq!(feature.state().unwrap().scope, TowerScope::Workspace);

    // Override hit map cleanly for deterministic mouse hit tests.
    feature.apply_layout(
        Some(4),
        0,
        vec![
            TowerHitRow {
                screen_y: 6,
                thread_id: "t2".to_string(),
            },
            TowerHitRow {
                screen_y: 7,
                thread_id: "t1".to_string(),
            },
        ],
    );

    let miss = feature.on_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 10,
            row: 2,
            modifiers: KeyModifiers::NONE,
        },
        &view_no_sel,
    );
    assert_eq!(miss.effects, vec![HostEffect::ClearPaneSelection]);

    let click1 = feature.on_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 10,
            row: 7,
            modifiers: KeyModifiers::NONE,
        },
        &view_no_sel,
    );
    assert!(click1.handled);
    assert_eq!(
        feature.state().unwrap().selected_thread_id.as_deref(),
        Some("t1")
    );
    assert!(!click1
        .effects
        .iter()
        .any(|e| matches!(e, HostEffect::SwitchThread(_))));

    let click2 = feature.on_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 10,
            row: 7,
            modifiers: KeyModifiers::NONE,
        },
        &view_no_sel,
    );
    assert!(click2
        .effects
        .contains(&HostEffect::SwitchThread("t1".to_string())));

    // Esc with pane selection emits ClearPaneSelection without closing.
    let esc_sel = feature.on_key(key(KeyCode::Esc), &view_with_sel);
    assert!(esc_sel.effects.contains(&HostEffect::ClearPaneSelection));
    assert!(!esc_sel.effects.contains(&HostEffect::CloseSelf));
    assert!(feature.is_active());

    // Esc without selection emits CloseSelf and deactivates feature.
    let esc_close = feature.on_key(key(KeyCode::Esc), &view_no_sel);
    assert!(esc_close.effects.contains(&HostEffect::CloseSelf));
    assert!(!feature.is_active());

    // 'q' through FeatureHost emits CloseSelf and deactivates stage.
    feature.open(TowerScope::Workspace);
    let mut host = FeatureHost::new();
    host.register_stage(Box::new(feature)).unwrap();
    assert!(host.has_active_stage());
    let (id, q_out) = host
        .dispatch_stage_key(key(KeyCode::Char('q')), &view_no_sel)
        .expect("active stage receives 'q'");
    assert_eq!(id, FeatureId::ControlTower);
    assert!(q_out.effects.contains(&HostEffect::CloseSelf));
    assert!(!host.has_active_stage());
}

#[test]
fn filter_tower_snapshot_recent_hides_quiet_idle_rows_and_tracks_count() {
    let mut quiet = make_row("t-quiet", "Quiet", TowerPhaseTone::Idle, 4, "idle");
    quiet.is_recent = false;
    let recent_idle = make_row("t-recent", "Recent", TowerPhaseTone::Idle, 4, "idle");
    let active = make_row("t-active", "Active", TowerPhaseTone::Active, 2, "streaming");
    let mut stale_queued = make_row(
        "t-queued",
        "Queued",
        TowerPhaseTone::Queued,
        3,
        "queued (1)",
    );
    stale_queued.is_recent = false;
    stale_queued.queued_turns = 1;

    let base = make_snapshot(vec![quiet, recent_idle, active, stale_queued]);
    let filtered = super::control_tower::filter_tower_snapshot(&base, TowerFilter::Recent);
    let ids: Vec<&str> = filtered.rows.iter().map(|r| r.thread_id.as_str()).collect();
    assert_eq!(ids, vec!["t-recent", "t-active", "t-queued"]);
    assert_eq!(filtered.hidden_quiet_count, 1);

    let all = super::control_tower::filter_tower_snapshot(&base, TowerFilter::All);
    assert_eq!(all.rows.len(), 4);
    assert_eq!(all.hidden_quiet_count, 0);
}
