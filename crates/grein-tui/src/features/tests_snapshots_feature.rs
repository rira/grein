use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::model::ThreadId;
use grein_core::{
    SnapshotBackend, SnapshotDiffSummary, SnapshotId, SnapshotTrigger, WorkspaceSnapshot,
};
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

use crate::app::AppAction;
use crate::keymap::Keymap;
use crate::theme::ThemePalette;

use super::host::FeatureHost;
use super::keybinds::verify_descriptor_collisions;
use super::snapshots::{
    toggle_diff, ArmedSnapshotAction, ArmedSnapshotActionKind, SnapshotDiffMode, SnapshotHitRow,
    SnapshotsFeature, SNAPSHOTS_DESCRIPTOR,
};
use super::spi::{
    FeatureId, FeatureKind, HostEffect, HostView, KeyScope, NoticeKind, StageFeatureComponent,
};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn shift_key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::SHIFT)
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
        active_thread_id: "thread-1",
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

fn make_snapshot(
    thread_id: ThreadId,
    trigger: SnapshotTrigger,
    label: Option<&str>,
    created_at_ms: i64,
) -> WorkspaceSnapshot {
    WorkspaceSnapshot {
        id: SnapshotId::new_v7(),
        thread_id,
        node_id: None,
        turn_id: None,
        tool_call_id: None,
        tool_name: None,
        trigger,
        label: label.map(str::to_string),
        workspace_root: "/tmp/repo".to_string(),
        worktree_path: "/tmp/repo".to_string(),
        backend: SnapshotBackend::GitTree,
        git_ref: Some("refs/grein/snapshots/1".to_string()),
        commit_oid: Some("abc123".to_string()),
        tree_oid: Some("def456".to_string()),
        base_head_oid: Some("000111".to_string()),
        base_branch: Some("main".to_string()),
        shadow_path: None,
        files_changed: 2,
        insertions: 10,
        deletions: 3,
        pinned: trigger == SnapshotTrigger::Manual,
        created_at_ms,
    }
}

#[test]
fn descriptor_has_expected_metadata_commands_and_zero_collisions() {
    assert_eq!(SNAPSHOTS_DESCRIPTOR.id, FeatureId::TimeTravelSnapshots);
    assert_eq!(SNAPSHOTS_DESCRIPTOR.slug, "snapshots");
    assert_eq!(SNAPSHOTS_DESCRIPTOR.name, "Time-Travel Snapshots");
    assert_eq!(SNAPSHOTS_DESCRIPTOR.kind, FeatureKind::StageView);
    assert!(SNAPSHOTS_DESCRIPTOR
        .commands
        .iter()
        .any(|c| c.name == "snapshots" && c.aliases.contains(&"rewind")));
    assert!(SNAPSHOTS_DESCRIPTOR
        .commands
        .iter()
        .any(|c| c.name == "checkpoint"));
    for kb in SNAPSHOTS_DESCRIPTOR.keybinds {
        assert_eq!(
            kb.scope,
            KeyScope::FeatureView(FeatureId::TimeTravelSnapshots)
        );
    }
    assert!(verify_descriptor_collisions(&[&SNAPSHOTS_DESCRIPTOR]).is_ok());

    let mut host = FeatureHost::new();
    host.register_stage(Box::new(SnapshotsFeature::new()))
        .expect("snapshots stage registers cleanly");
    assert!(host.verify_keybinds().is_ok());
    assert_eq!(
        host.resolve_command("timeline").map(|(d, _)| d.id),
        Some(FeatureId::TimeTravelSnapshots)
    );
    assert_eq!(
        host.resolve_command("/checkpoint").map(|(d, _)| d.id),
        Some(FeatureId::TimeTravelSnapshots)
    );
}

#[test]
fn navigation_scroll_bounds_and_diff_toggle() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let view = host_view(&theme, &keymap, false);

    let tid = ThreadId::new_v7();
    let s_old = make_snapshot(tid, SnapshotTrigger::TurnStart, Some("old"), 100);
    let s_mid = make_snapshot(tid, SnapshotTrigger::PreEdit, Some("mid"), 200);
    let s_new = make_snapshot(tid, SnapshotTrigger::Manual, Some("new"), 300);

    let mut feature = SnapshotsFeature::new();
    feature.set_snapshots(vec![s_old.clone(), s_new.clone(), s_mid.clone()]);
    feature.open(tid.to_string(), "Main", None);
    assert!(feature.is_active());
    assert_eq!(
        feature.state().unwrap().selected_snapshot_id,
        Some(s_new.id)
    );

    assert!(feature.on_key(key(KeyCode::Char('j')), &view).handled);
    assert_eq!(
        feature.state().unwrap().selected_snapshot_id,
        Some(s_mid.id)
    );
    assert!(feature.on_key(key(KeyCode::Char('k')), &view).handled);
    assert_eq!(
        feature.state().unwrap().selected_snapshot_id,
        Some(s_new.id)
    );
    assert!(feature.on_key(key(KeyCode::End), &view).handled);
    assert_eq!(
        feature.state().unwrap().selected_snapshot_id,
        Some(s_old.id)
    );
    assert!(feature.on_key(key(KeyCode::Home), &view).handled);
    assert_eq!(
        feature.state().unwrap().selected_snapshot_id,
        Some(s_new.id)
    );

    feature.apply_layout(Some(5), 0, Vec::new());
    feature.on_key(key(KeyCode::PageDown), &view);
    assert_eq!(feature.state().unwrap().scroll_y, 5);
    feature.on_key(ctrl_key(KeyCode::Char('u')), &view);
    assert_eq!(feature.state().unwrap().scroll_y, 0);

    let diff_out = feature.on_key(key(KeyCode::Char('d')), &view);
    assert!(diff_out.handled);
    assert!(feature.state().unwrap().show_diff);
    assert_eq!(feature.state().unwrap().diff_loading, Some(s_new.id));
    assert!(diff_out.effects.iter().any(|e| matches!(
        e,
        HostEffect::QueueAction(AppAction::PreviewSnapshotDiff {
            snapshot_id,
            compare_to: None,
            ..
        }) if *snapshot_id == s_new.id
    )));

    feature.apply_diff_loaded(SnapshotDiffSummary {
        snapshot_id: s_new.id,
        compare_to_snapshot_id: None,
        files_changed: 1,
        insertions: 2,
        deletions: 1,
        diff_text: "+a\n+b\n-c".to_string(),
        truncated: false,
    });
    feature.on_key(ctrl_key(KeyCode::Char('f')), &view);
    assert_eq!(feature.state().unwrap().diff_scroll_y, 2);
    feature.on_key(ctrl_key(KeyCode::Char('b')), &view);
    assert_eq!(feature.state().unwrap().diff_scroll_y, 0);

    let next_row_out = feature.on_key(key(KeyCode::Down), &view);
    assert_eq!(
        feature.state().unwrap().selected_snapshot_id,
        Some(s_mid.id)
    );
    assert!(next_row_out.effects.iter().any(|e| matches!(
        e,
        HostEffect::QueueAction(AppAction::PreviewSnapshotDiff {
            snapshot_id,
            compare_to: None,
            ..
        }) if *snapshot_id == s_mid.id
    )));
}

#[test]
fn pin_checkpoint_and_arm_confirm_workflow() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let view = host_view(&theme, &keymap, false);

    let tid = ThreadId::new_v7();
    let s1 = make_snapshot(tid, SnapshotTrigger::TurnStart, Some("turn"), 100);

    let mut feature = SnapshotsFeature::new();
    feature.set_snapshots(vec![s1.clone()]);
    feature.open(tid.to_string(), "Main", None);

    let pin_out = feature.on_key(key(KeyCode::Char('p')), &view);
    assert!(pin_out
        .effects
        .contains(&HostEffect::QueueAction(AppAction::SetSnapshotPinned {
            thread_id: tid.to_string(),
            snapshot_id: s1.id,
            pinned: true,
        })));

    let save_out = feature.on_key(key(KeyCode::Char('s')), &view);
    assert!(save_out
        .effects
        .contains(&HostEffect::QueueAction(AppAction::CreateSnapshot {
            thread_id: tid.to_string(),
            label: None,
            pinned: true,
        })));

    // Arm fork with 'f' -> confirm with 'y'
    let arm_fork = feature.on_key(key(KeyCode::Char('f')), &view);
    assert_eq!(
        feature.state().unwrap().armed_action,
        Some(ArmedSnapshotAction {
            snapshot_id: s1.id,
            kind: ArmedSnapshotActionKind::RewindAndFork,
        })
    );
    assert!(arm_fork.effects.iter().any(|e| matches!(
        e,
        HostEffect::ShowNotice {
            kind: NoticeKind::Info,
            ..
        }
    )));
    let confirm_fork = feature.on_key(key(KeyCode::Char('y')), &view);
    assert!(feature.state().unwrap().armed_action.is_none());
    assert!(confirm_fork.effects.contains(&HostEffect::QueueAction(
        AppAction::RewindAndForkSnapshot {
            snapshot_id: s1.id,
            title: None,
        }
    )));

    // Arm fork with Enter -> disarm with 'n'
    feature.on_key(key(KeyCode::Enter), &view);
    assert!(feature.state().unwrap().armed_action.is_some());
    let disarm = feature.on_key(key(KeyCode::Char('n')), &view);
    assert!(feature.state().unwrap().armed_action.is_none());
    assert!(disarm.effects.iter().any(|e| matches!(
        e,
        HostEffect::ShowNotice {
            message,
            ..
        } if message == "Snapshot action disarmed"
    )));

    // Arm restore files only ('r') -> confirm with 'y'
    feature.on_key(key(KeyCode::Char('r')), &view);
    let confirm_restore_files = feature.on_key(key(KeyCode::Char('y')), &view);
    assert!(confirm_restore_files
        .effects
        .contains(&HostEffect::QueueAction(AppAction::RestoreSnapshot {
            snapshot_id: s1.id,
            restore_conversation: false,
        })));

    // Arm restore with conversation ('R') -> non-'y' key disarms cleanly
    feature.on_key(shift_key(KeyCode::Char('R')), &view);
    assert_eq!(
        feature.state().unwrap().armed_action,
        Some(ArmedSnapshotAction {
            snapshot_id: s1.id,
            kind: ArmedSnapshotActionKind::RestoreWithConversation,
        })
    );
    let ro_out = feature.on_key(key(KeyCode::Char('x')), &view);
    assert!(feature.state().unwrap().armed_action.is_none());
    assert!(ro_out.effects.contains(&HostEffect::ShowNotice {
        kind: NoticeKind::Warning,
        message: "Snapshots timeline is read-only — press Esc to return".to_string(),
        detail: None,
    }));

    // Arm 'R' -> confirm with 'y'
    feature.on_key(shift_key(KeyCode::Char('R')), &view);
    let confirm_restore_conv = feature.on_key(key(KeyCode::Char('y')), &view);
    assert!(confirm_restore_conv
        .effects
        .contains(&HostEffect::QueueAction(AppAction::RestoreSnapshot {
            snapshot_id: s1.id,
            restore_conversation: true,
        })));
}

#[test]
fn esc_cascade_mouse_click_and_render() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let view_no_sel = host_view(&theme, &keymap, false);
    let view_with_sel = host_view(&theme, &keymap, true);

    let tid = ThreadId::new_v7();
    let s1 = make_snapshot(tid, SnapshotTrigger::Manual, Some("one"), 100);
    let s2 = make_snapshot(tid, SnapshotTrigger::Manual, Some("two"), 200);

    let mut feature = SnapshotsFeature::new();
    feature.set_snapshots(vec![s1.clone(), s2.clone()]);
    feature.open(tid.to_string(), "Main", None);

    // Render into TestBackend to populate layout & hit_map cleanly
    let backend = TestBackend::new(90, 20);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let area = f.area();
            feature.render(f, area, &view_no_sel);
        })
        .unwrap();
    assert!(!feature.state().unwrap().hit_map.is_empty());

    // Simulate hit row at y=8 for s1
    feature.apply_layout(
        Some(0),
        0,
        vec![SnapshotHitRow {
            screen_y: 8,
            snapshot_id: s1.id,
        }],
    );

    // Click outside hit row emits ClearPaneSelection
    let miss_out = feature.on_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 10,
            row: 2,
            modifiers: KeyModifiers::NONE,
        },
        &view_no_sel,
    );
    assert_eq!(miss_out.effects, vec![HostEffect::ClearPaneSelection]);

    // Single click selects s1 without opening diff; double click opens diff
    let click1 = feature.on_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 10,
            row: 8,
            modifiers: KeyModifiers::NONE,
        },
        &view_no_sel,
    );
    assert!(click1.handled);
    assert_eq!(feature.state().unwrap().selected_snapshot_id, Some(s1.id));
    assert!(!feature.state().unwrap().show_diff);

    let click2 = feature.on_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 10,
            row: 8,
            modifiers: KeyModifiers::NONE,
        },
        &view_no_sel,
    );
    assert!(feature.state().unwrap().show_diff);
    assert!(click2.effects.iter().any(|e| matches!(
        e,
        HostEffect::QueueAction(AppAction::PreviewSnapshotDiff {
            snapshot_id,
            compare_to: None,
            ..
        }) if *snapshot_id == s1.id
    )));

    // Esc cascade: armed -> disarm -> selection -> show_diff -> CloseSelf
    feature.on_key(key(KeyCode::Char('f')), &view_with_sel);
    let esc1 = feature.on_key(key(KeyCode::Esc), &view_with_sel);
    assert!(feature.state().unwrap().armed_action.is_none());
    assert!(feature.state().unwrap().show_diff);
    assert!(!esc1.effects.contains(&HostEffect::ClearPaneSelection));
    assert!(!esc1.effects.contains(&HostEffect::CloseSelf));

    let esc2 = feature.on_key(key(KeyCode::Esc), &view_with_sel);
    assert!(esc2.effects.contains(&HostEffect::ClearPaneSelection));
    assert!(feature.state().unwrap().show_diff);
    assert!(!esc2.effects.contains(&HostEffect::CloseSelf));

    let esc3 = feature.on_key(key(KeyCode::Esc), &view_no_sel);
    assert!(!feature.state().unwrap().show_diff);
    assert!(!esc3.effects.contains(&HostEffect::CloseSelf));
    assert!(feature.is_active());

    let esc4 = feature.on_key(key(KeyCode::Esc), &view_no_sel);
    assert!(esc4.effects.contains(&HostEffect::CloseSelf));
    assert!(!feature.is_active());

    // 'q' closes directly
    feature.open(tid.to_string(), "Main", None);
    let quit_out = feature.on_key(key(KeyCode::Char('q')), &view_no_sel);
    assert!(quit_out.effects.contains(&HostEffect::CloseSelf));
    assert!(!feature.is_active());
}

#[test]
fn tab_toggles_diff_mode_persists_selection_and_clamps_to_rendered_diff_max_scroll() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let view = host_view(&theme, &keymap, false);

    let tid = ThreadId::new_v7();
    let s_old = make_snapshot(tid, SnapshotTrigger::TurnStart, Some("old"), 100);
    let s_new = make_snapshot(tid, SnapshotTrigger::Manual, Some("new"), 200);

    let mut feature = SnapshotsFeature::new();
    feature.set_snapshots(vec![s_old.clone(), s_new.clone()]);
    feature.open(tid.to_string(), "Main", None);
    feature.state_mut().unwrap().selected_snapshot_id = None;

    let snaps = feature.snapshots().to_vec();
    let open_out = toggle_diff(feature.state_mut().unwrap(), &snaps);
    assert_eq!(
        feature.state().unwrap().selected_snapshot_id,
        Some(s_new.id)
    );
    assert!(open_out.iter().any(|e| matches!(
        e,
        HostEffect::QueueAction(AppAction::PreviewSnapshotDiff {
            snapshot_id,
            compare_to: None,
            ..
        }) if *snapshot_id == s_new.id
    )));
    feature.apply_diff_loaded(SnapshotDiffSummary {
        snapshot_id: s_new.id,
        compare_to_snapshot_id: None,
        files_changed: 1,
        insertions: 1,
        deletions: 0,
        diff_text: "+1\n+2\n+3\n+4\n+5\n+6".to_string(),
        truncated: false,
    });
    assert!(feature.state().unwrap().diff_preview.is_some());

    // Render sets diff_max_scroll and diff_viewport_height; scroll_down clamps to diff_max_scroll
    let mut terminal = Terminal::new(TestBackend::new(90, 18)).unwrap();
    terminal
        .draw(|f| {
            let area = f.area();
            feature.render(f, area, &view);
        })
        .unwrap();
    let rendered_max = feature.state().unwrap().diff_max_scroll;
    assert!(feature.state().unwrap().diff_viewport_height.is_some());
    feature.state_mut().unwrap().scroll_down(50);
    assert_eq!(feature.state().unwrap().diff_scroll_y, rendered_max);

    // Tab toggles to VsPrevious and requests (s_old, Some(s_new))
    let tab_prev = feature.on_key(key(KeyCode::Tab), &view);
    assert_eq!(
        feature.state().unwrap().diff_mode,
        SnapshotDiffMode::VsPrevious
    );
    assert!(feature.state().unwrap().show_diff);
    assert!(tab_prev.effects.iter().any(|e| matches!(
        e,
        HostEffect::QueueAction(AppAction::PreviewSnapshotDiff {
            snapshot_id,
            compare_to,
            ..
        }) if *snapshot_id == s_old.id && *compare_to == Some(s_new.id)
    )));
    feature.apply_diff_loaded(SnapshotDiffSummary {
        snapshot_id: s_old.id,
        compare_to_snapshot_id: Some(s_new.id),
        files_changed: 1,
        insertions: 1,
        deletions: 0,
        diff_text: "+delta".to_string(),
        truncated: false,
    });
    assert_eq!(
        feature
            .state()
            .unwrap()
            .diff_preview
            .as_ref()
            .and_then(|d| d.compare_to_snapshot_id),
        Some(s_new.id)
    );

    // BackTab toggles back to VsLive and requests (s_new, None)
    let tab_live = feature.on_key(key(KeyCode::BackTab), &view);
    assert_eq!(feature.state().unwrap().diff_mode, SnapshotDiffMode::VsLive);
    assert!(tab_live.effects.iter().any(|e| matches!(
        e,
        HostEffect::QueueAction(AppAction::PreviewSnapshotDiff {
            snapshot_id,
            compare_to: None,
            ..
        }) if *snapshot_id == s_new.id
    )));
}
