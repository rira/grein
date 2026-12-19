use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::model::{NodeId, ThreadId};
use grein_core::{
    RaceApplyPreflight, RaceId, RaceResolutionMode, RaceSnapshot, RaceStatus, RacerSnapshot,
    RacerStatus,
};
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

use crate::app::AppAction;
use crate::keymap::Keymap;
use crate::theme::ThemePalette;

use super::host::FeatureHost;
use super::keybinds::verify_descriptor_collisions;
use super::race::{RaceFeature, RaceHitRow, RACE_DESCRIPTOR};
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

fn make_racer(
    slot: u8,
    thread_id: ThreadId,
    provider: &str,
    status: RacerStatus,
    preflight: Option<RaceApplyPreflight>,
) -> RacerSnapshot {
    RacerSnapshot {
        slot,
        thread_id,
        provider_id: Some(provider.to_string()),
        model_override: None,
        effort_override: None,
        label: Some(format!("R{}", slot + 1)),
        worktree_path: Some(format!("/tmp/wt-{provider}")),
        branch_name: Some(format!("race/{provider}")),
        status,
        live_phase: None,
        started_at_ms: Some(1_000),
        ended_at_ms: Some(2_000),
        elapsed_ms: Some(1_000),
        files_changed: 2,
        insertions: 10,
        deletions: 3,
        input_tokens: 100,
        output_tokens: 50,
        preflight,
        error: None,
    }
}

fn make_race(
    parent_id: ThreadId,
    racers: Vec<RacerSnapshot>,
    status: RaceStatus,
    created_at_ms: i64,
) -> RaceSnapshot {
    RaceSnapshot {
        id: RaceId::new_v7(),
        parent_thread_id: parent_id,
        fork_node_id: NodeId::new_v7(),
        prompt: "Implement feature".to_string(),
        workspace_root: "/tmp/repo".to_string(),
        base_cwd: "/tmp/repo".to_string(),
        base_ref: Some("abc123".to_string()),
        base_branch: Some("main".to_string()),
        base_dirty: false,
        status,
        winner_thread_id: None,
        resolution_mode: None,
        created_at_ms,
        resolved_at_ms: None,
        racers,
    }
}

#[test]
fn descriptor_has_expected_metadata_commands_and_zero_collisions() {
    assert_eq!(RACE_DESCRIPTOR.id, FeatureId::ForkAndRace);
    assert_eq!(RACE_DESCRIPTOR.slug, "race");
    assert_eq!(RACE_DESCRIPTOR.name, "Fork and Race");
    assert_eq!(RACE_DESCRIPTOR.kind, FeatureKind::StageView);
    assert!(RACE_DESCRIPTOR
        .commands
        .iter()
        .any(|c| c.name == "race"));
    for kb in RACE_DESCRIPTOR.keybinds {
        assert_eq!(kb.scope, KeyScope::FeatureView(FeatureId::ForkAndRace));
    }
    assert!(verify_descriptor_collisions(&[&RACE_DESCRIPTOR]).is_ok());

    let mut host = FeatureHost::new();
    host.register_stage(Box::new(RaceFeature::new()))
        .expect("race stage registers cleanly");
    assert!(host.verify_keybinds().is_ok());
    assert_eq!(
        host.resolve_command("race").map(|(d, _)| d.id),
        Some(FeatureId::ForkAndRace)
    );
    assert_eq!(
        host.resolve_command("/:race").map(|(d, _)| d.id),
        Some(FeatureId::ForkAndRace)
    );
}

#[test]
fn navigation_scroll_bounds_and_open_selection() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let view = host_view(&theme, &keymap, false);

    let parent_id = ThreadId::new_v7();
    let t1 = ThreadId::new_v7();
    let t2 = ThreadId::new_v7();
    let t3 = ThreadId::new_v7();
    let race = make_race(
        parent_id,
        vec![
            make_racer(0, t1, "claude", RacerStatus::Completed, None),
            make_racer(1, t2, "codex", RacerStatus::Completed, None),
            make_racer(2, t3, "gemini", RacerStatus::Completed, None),
        ],
        RaceStatus::Ready,
        200,
    );

    let mut feature = RaceFeature::new();
    assert!(!feature.open(None, &parent_id.to_string()));
    assert!(!feature.is_active());

    feature.set_races(vec![race.clone()]);
    assert!(feature.open(None, &parent_id.to_string()));
    assert!(feature.is_active());
    assert_eq!(feature.state().unwrap().race_id, race.id);
    assert_eq!(feature.state().unwrap().selected_slot, 0);

    assert!(feature.on_key(key(KeyCode::Char('j')), &view).handled);
    assert_eq!(feature.state().unwrap().selected_slot, 1);
    assert!(feature.on_key(key(KeyCode::Down), &view).handled);
    assert_eq!(feature.state().unwrap().selected_slot, 2);
    assert!(feature.on_key(key(KeyCode::Char('k')), &view).handled);
    assert_eq!(feature.state().unwrap().selected_slot, 1);
    assert!(feature.on_key(key(KeyCode::Home), &view).handled);
    assert_eq!(feature.state().unwrap().selected_slot, 0);
    assert!(feature.on_key(key(KeyCode::End), &view).handled);
    assert_eq!(feature.state().unwrap().selected_slot, 2);

    feature.apply_layout(Some(8), 0, Vec::new());
    feature.on_key(key(KeyCode::PageDown), &view);
    assert_eq!(feature.state().unwrap().scroll_y, 8);
    feature.on_key(ctrl_key(KeyCode::Char('u')), &view);
    assert_eq!(feature.state().unwrap().scroll_y, 0);
    feature.on_key(ctrl_key(KeyCode::Char('f')), &view);
    assert_eq!(feature.state().unwrap().scroll_y, 8);
    feature.on_key(ctrl_key(KeyCode::Char('b')), &view);
    assert_eq!(feature.state().unwrap().scroll_y, 0);

    assert!(!feature.on_key(key(KeyCode::Char('z')), &view).handled);
}

#[test]
fn arm_disarm_preflight_and_confirm_workflows() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let view = host_view(&theme, &keymap, false);

    let parent_id = ThreadId::new_v7();
    let t_dirty = ThreadId::new_v7();
    let t_clean = ThreadId::new_v7();
    let t_unsupported = ThreadId::new_v7();
    let race = make_race(
        parent_id,
        vec![
            make_racer(
                0,
                t_dirty,
                "claude",
                RacerStatus::Completed,
                Some(RaceApplyPreflight::DirtyTarget { dirty_files: 2 }),
            ),
            make_racer(
                1,
                t_clean,
                "codex",
                RacerStatus::Completed,
                Some(RaceApplyPreflight::Clean),
            ),
            make_racer(
                2,
                t_unsupported,
                "gemini",
                RacerStatus::Completed,
                Some(RaceApplyPreflight::Unsupported {
                    reason: "no branch".to_string(),
                }),
            ),
        ],
        RaceStatus::Ready,
        200,
    );
    let race_id = race.id;

    let mut feature = RaceFeature::new();
    feature.set_races(vec![race]);
    assert!(feature.open(Some(race_id), &parent_id.to_string()));

    // Dirty target requires two 'y' presses
    let arm_dirty = feature.on_key(key(KeyCode::Char('a')), &view);
    assert!(arm_dirty.handled);
    let armed = feature.state().unwrap().armed_action.as_ref().unwrap();
    assert!(armed.requires_dirty_override);
    assert!(!armed.allow_dirty_target);

    let override_out = feature.on_key(key(KeyCode::Char('y')), &view);
    assert!(feature
        .state()
        .unwrap()
        .armed_action
        .as_ref()
        .unwrap()
        .allow_dirty_target);
    assert!(!override_out
        .effects
        .iter()
        .any(|e| matches!(e, HostEffect::QueueAction(_))));

    let confirm_dirty = feature.on_key(key(KeyCode::Char('y')), &view);
    assert!(feature.state().unwrap().armed_action.is_none());
    assert!(confirm_dirty.effects.contains(&HostEffect::QueueAction(
        AppAction::ResolveRaceWinner {
            race_id,
            winner_thread_id: t_dirty.to_string(),
            mode: RaceResolutionMode::Apply,
            allow_dirty_target: true,
            prune_losers: true,
        }
    )));

    // Move to slot 1: 'r' triggers preflight, 'o' + 'y' adopts, 's' + 'n' disarms, 'x' + 'y' cancels
    feature.on_key(key(KeyCode::Down), &view);
    let preflight_out = feature.on_key(key(KeyCode::Char('r')), &view);
    assert!(preflight_out.effects.contains(&HostEffect::QueueAction(
        AppAction::PreflightRaceWinner {
            race_id,
            winner_thread_id: t_clean.to_string(),
        }
    )));

    feature.on_key(key(KeyCode::Char('o')), &view);
    let adopt_out = feature.on_key(key(KeyCode::Char('y')), &view);
    assert!(adopt_out.effects.contains(&HostEffect::QueueAction(
        AppAction::ResolveRaceWinner {
            race_id,
            winner_thread_id: t_clean.to_string(),
            mode: RaceResolutionMode::Adopt,
            allow_dirty_target: false,
            prune_losers: true,
        }
    )));

    feature.on_key(key(KeyCode::Char('s')), &view);
    let disarm_out = feature.on_key(key(KeyCode::Char('n')), &view);
    assert!(feature.state().unwrap().armed_action.is_none());
    assert!(disarm_out.effects.contains(&HostEffect::ShowNotice {
        kind: NoticeKind::Info,
        message: "Race action disarmed".to_string(),
        detail: None,
    }));

    feature.on_key(key(KeyCode::Char('x')), &view);
    let cancel_out = feature.on_key(key(KeyCode::Char('y')), &view);
    assert!(cancel_out
        .effects
        .contains(&HostEffect::QueueAction(AppAction::CancelRace {
            race_id,
        })));

    // Slot 2 unsupported apply refuses to arm
    feature.on_key(key(KeyCode::Down), &view);
    let unsup_out = feature.on_key(key(KeyCode::Char('a')), &view);
    assert!(feature.state().unwrap().armed_action.is_none());
    assert!(unsup_out.effects.iter().any(|e| matches!(
        e,
        HostEffect::ShowNotice {
            kind: NoticeKind::Warning,
            message,
            ..
        } if message.contains("Apply unavailable")
    )));
}

#[test]
fn jump_diff_trace_esc_cascade_and_mouse_render_lifecycle() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let view_no_sel = host_view(&theme, &keymap, false);
    let view_with_sel = host_view(&theme, &keymap, true);

    let parent_id = ThreadId::new_v7();
    let t1 = ThreadId::new_v7();
    let t2 = ThreadId::new_v7();
    let race = make_race(
        parent_id,
        vec![
            make_racer(0, t1, "claude", RacerStatus::Completed, None),
            make_racer(1, t2, "codex", RacerStatus::Completed, None),
        ],
        RaceStatus::Ready,
        200,
    );
    let race_id = race.id;

    let mut feature = RaceFeature::new();
    feature.set_races(vec![race]);
    assert!(feature.open(Some(race_id), &parent_id.to_string()));

    // Enter emits SwitchThread + CloseSelf and deactivates feature
    let enter_out = feature.on_key(key(KeyCode::Enter), &view_no_sel);
    assert!(enter_out
        .effects
        .contains(&HostEffect::SwitchThread(t1.to_string())));
    assert!(enter_out.effects.contains(&HostEffect::CloseSelf));
    assert!(!feature.is_active());

    // 'd' emits SwitchThread + FetchWorktreeDiff + CloseSelf and deactivates
    assert!(feature.open(Some(race_id), &parent_id.to_string()));
    let diff_out = feature.on_key(key(KeyCode::Char('d')), &view_no_sel);
    assert!(diff_out
        .effects
        .contains(&HostEffect::SwitchThread(t1.to_string())));
    assert!(diff_out.effects.contains(&HostEffect::QueueAction(
        AppAction::FetchWorktreeDiff {
            path: "/tmp/wt-claude".to_string(),
        }
    )));
    assert!(diff_out.effects.contains(&HostEffect::CloseSelf));
    assert!(!feature.is_active());

    // 't' emits SwitchThread + OpenFeature(TraceInspector) + CloseSelf and deactivates
    assert!(feature.open(Some(race_id), &parent_id.to_string()));
    let trace_out = feature.on_key(key(KeyCode::Char('t')), &view_no_sel);
    assert!(trace_out
        .effects
        .contains(&HostEffect::SwitchThread(t1.to_string())));
    assert!(trace_out
        .effects
        .contains(&HostEffect::OpenFeature(FeatureId::TraceInspector)));
    assert!(trace_out.effects.contains(&HostEffect::CloseSelf));
    assert!(!feature.is_active());

    // Render into TestBackend populates hit_map
    assert!(feature.open(Some(race_id), &parent_id.to_string()));
    let backend = TestBackend::new(100, 20);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let area = f.area();
            feature.render(f, area, &view_no_sel);
        })
        .unwrap();
    assert_eq!(feature.state().unwrap().hit_map.len(), 2);

    // Miss click clears selection; single click selects slot 1; double click jumps & closes
    feature.apply_layout(
        Some(0),
        0,
        vec![RaceHitRow {
            screen_y: 8,
            slot: 1,
            thread_id: t2.to_string(),
        }],
    );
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
    assert!(feature.is_active());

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
    assert_eq!(feature.state().unwrap().selected_slot, 1);
    assert!(feature.is_active());

    let click2 = feature.on_mouse(
        MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 10,
            row: 8,
            modifiers: KeyModifiers::NONE,
        },
        &view_no_sel,
    );
    assert!(click2
        .effects
        .contains(&HostEffect::SwitchThread(t2.to_string())));
    assert!(click2.effects.contains(&HostEffect::CloseSelf));
    assert!(!feature.is_active());

    // Esc cascade: armed -> disarm -> selection -> CloseSelf
    assert!(feature.open(Some(race_id), &parent_id.to_string()));
    feature.on_key(key(KeyCode::Char('o')), &view_with_sel);
    let esc1 = feature.on_key(key(KeyCode::Esc), &view_with_sel);
    assert!(feature.state().unwrap().armed_action.is_none());
    assert!(!esc1.effects.contains(&HostEffect::ClearPaneSelection));
    assert!(!esc1.effects.contains(&HostEffect::CloseSelf));
    assert!(feature.is_active());

    let esc2 = feature.on_key(key(KeyCode::Esc), &view_with_sel);
    assert!(esc2.effects.contains(&HostEffect::ClearPaneSelection));
    assert!(!esc2.effects.contains(&HostEffect::CloseSelf));
    assert!(feature.is_active());

    let esc3 = feature.on_key(key(KeyCode::Esc), &view_no_sel);
    assert!(esc3.effects.contains(&HostEffect::CloseSelf));
    assert!(!feature.is_active());

    // 'q' closes directly
    assert!(feature.open(Some(race_id), &parent_id.to_string()));
    let quit_out = feature.on_key(key(KeyCode::Char('q')), &view_no_sel);
    assert!(quit_out.effects.contains(&HostEffect::CloseSelf));
    assert!(!feature.is_active());
}

#[test]
fn feature_host_dispatch_and_terminal_race_guard() {
    let theme = ThemePalette::default();
    let keymap = Keymap::default();
    let view = host_view(&theme, &keymap, false);

    let parent_id = ThreadId::new_v7();
    let t1 = ThreadId::new_v7();
    let race = make_race(
        parent_id,
        vec![make_racer(0, t1, "claude", RacerStatus::Completed, None)],
        RaceStatus::Resolved,
        500,
    );
    let race_id = race.id;

    let mut feature = RaceFeature::new();
    feature.set_races(vec![race]);
    assert!(feature.open(Some(race_id), &parent_id.to_string()));

    let mut host = FeatureHost::new();
    host.register_stage(Box::new(feature)).unwrap();
    assert!(host.has_active_stage());

    let (id, out) = host
        .dispatch_stage_key(key(KeyCode::Char('a')), &view)
        .expect("active stage receives key");
    assert_eq!(id, FeatureId::ForkAndRace);
    assert!(out.effects.contains(&HostEffect::ShowNotice {
        kind: NoticeKind::Warning,
        message: "Race is already resolved".to_string(),
        detail: None,
    }));

    let (id, cancel_out) = host
        .dispatch_stage_key(key(KeyCode::Char('x')), &view)
        .expect("active stage receives cancel key");
    assert_eq!(id, FeatureId::ForkAndRace);
    assert!(cancel_out.effects.contains(&HostEffect::ShowNotice {
        kind: NoticeKind::Warning,
        message: "Race is already finished".to_string(),
        detail: None,
    }));

    let backend = TestBackend::new(90, 20);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let area = f.area();
            assert_eq!(
                host.render_active_stage(f, area, &view),
                Some(FeatureId::ForkAndRace)
            );
        })
        .unwrap();

    let (id, quit_out) = host
        .dispatch_stage_key(key(KeyCode::Char('q')), &view)
        .expect("active stage closes on q");
    assert_eq!(id, FeatureId::ForkAndRace);
    assert!(quit_out.effects.contains(&HostEffect::CloseSelf));
    assert!(!host.has_active_stage());
}
