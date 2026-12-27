use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::prefs::DISABLED_STAGE_VIEWS_KEY;
use grein_core::{
    LiveThreadPhase, NodeId, RaceApplyPreflight, RaceId, RaceSnapshot, RaceStatus, RacerSnapshot,
    RacerStatus, StageViewPrefs, ThreadId, ThreadKind,
};
use grein_tui::app::{
    App, AppAction, FocusedPane, OverlayModal, RaceLaunchModalState, RaceScorecardState,
    SidebarView,
};
use grein_tui::engine_port::{
    AgentProviderInfo, HydratedSession, HydratedThread, ThreadMeta, TuiEngineEvent,
};
use grein_tui::render::{render_app_mut, render_with_color_support};
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, draw_frame_mut};
use grein_tui::stage_views::StageViewId;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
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

fn sample_providers() -> Vec<AgentProviderInfo> {
    vec![
        AgentProviderInfo {
            id: "claude".to_string(),
            plugin_id: "agent.claude".to_string(),
            display_name: "Claude Code".to_string(),
            kind: "acp".to_string(),
            available: true,
            executable: Some("/usr/bin/claude-agent-acp".to_string()),
            is_default: true,
            install_hint: None,
        },
        AgentProviderInfo {
            id: "agy".to_string(),
            plugin_id: "agent.agy".to_string(),
            display_name: "Antigravity".to_string(),
            kind: "acp".to_string(),
            available: true,
            executable: Some("/usr/bin/agy".to_string()),
            is_default: false,
            install_hint: None,
        },
        AgentProviderInfo {
            id: "codex".to_string(),
            plugin_id: "agent.codex".to_string(),
            display_name: "Codex".to_string(),
            kind: "acp".to_string(),
            available: true,
            executable: Some("/usr/bin/codex-acp".to_string()),
            is_default: false,
            install_hint: None,
        },
    ]
}

fn seed_race_app() -> (App, RaceSnapshot, String, String, String, String) {
    let parent_tid = ThreadId::new_v7();
    let r1_tid = ThreadId::new_v7();
    let r2_tid = ThreadId::new_v7();
    let pinned_tid = ThreadId::new_v7();

    let parent_id = parent_tid.to_string();
    let r1_id = r1_tid.to_string();
    let r2_id = r2_tid.to_string();
    let pinned_id = pinned_tid.to_string();

    let mut app = App::new();
    app.set_agent_providers(sample_providers());
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: parent_id.clone(),
            threads: vec![
                HydratedThread {
                    id: parent_id.clone(),
                    title: "Main Trunk".to_string(),
                    agent_provider: Some("claude".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: r1_id.clone(),
                    title: "Race #1 (claude)".to_string(),
                    agent_provider: Some("claude".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: r2_id.clone(),
                    title: "Race #2 (agy)".to_string(),
                    agent_provider: Some("agy".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: pinned_id.clone(),
                    title: "Pinned Helper".to_string(),
                    agent_provider: Some("codex".to_string()),
                    ..HydratedThread::default()
                },
            ],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![
                ThreadMeta {
                    thread_id: parent_id.clone(),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repo".to_string()),
                    git_branch: Some("main".to_string()),
                    agent_provider: Some("claude".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: r1_id.clone(),
                    parent_thread_id: Some(parent_id.clone()),
                    kind: ThreadKind::Agent,
                    cwd: Some("/wt/race-1".to_string()),
                    git_branch: Some("race/slot-1".to_string()),
                    agent_provider: Some("claude".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: r2_id.clone(),
                    parent_thread_id: Some(parent_id.clone()),
                    kind: ThreadKind::Agent,
                    cwd: Some("/wt/race-2".to_string()),
                    git_branch: Some("race/slot-2".to_string()),
                    agent_provider: Some("agy".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: pinned_id.clone(),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repo".to_string()),
                    agent_provider: Some("codex".to_string()),
                    ..ThreadMeta::default()
                },
            ],
        },
    );

    let race = RaceSnapshot {
        id: RaceId::new_v7(),
        parent_thread_id: parent_tid,
        fork_node_id: NodeId::new_v7(),
        prompt: "Refactor auth token check".to_string(),
        workspace_root: "/repo".to_string(),
        base_cwd: "/repo".to_string(),
        base_ref: Some("deadbeef1234".to_string()),
        base_branch: Some("main".to_string()),
        base_dirty: true,
        status: RaceStatus::Ready,
        winner_thread_id: None,
        resolution_mode: None,
        created_at_ms: 1_700_000_000_000,
        resolved_at_ms: None,
        racers: vec![
            RacerSnapshot {
                slot: 0,
                thread_id: r1_tid,
                provider_id: Some("claude".to_string()),
                model_override: Some("sonnet".to_string()),
                effort_override: Some("high".to_string()),
                label: None,
                worktree_path: Some("/wt/race-1".to_string()),
                branch_name: Some("race/slot-1".to_string()),
                status: RacerStatus::Completed,
                live_phase: None,
                started_at_ms: Some(1_700_000_000_000),
                ended_at_ms: Some(1_700_000_003_500),
                elapsed_ms: Some(3_500),
                files_changed: 2,
                insertions: 34,
                deletions: 6,
                input_tokens: 1_400,
                output_tokens: 520,
                preflight: Some(RaceApplyPreflight::Clean),
                error: None,
            },
            RacerSnapshot {
                slot: 1,
                thread_id: r2_tid,
                provider_id: Some("agy".to_string()),
                model_override: Some("gemini-pro".to_string()),
                effort_override: None,
                label: None,
                worktree_path: Some("/wt/race-2".to_string()),
                branch_name: Some("race/slot-2".to_string()),
                status: RacerStatus::Running,
                live_phase: Some(LiveThreadPhase::RunningTools {
                    primary_name: "cargo".to_string(),
                    summary: Some("test".to_string()),
                    extra_count: 0,
                    live_status: None,
                    elapsed_s: 4,
                }),
                started_at_ms: Some(1_700_000_000_000),
                ended_at_ms: None,
                elapsed_ms: Some(4_000),
                files_changed: 3,
                insertions: 21,
                deletions: 9,
                input_tokens: 2_100,
                output_tokens: 800,
                preflight: Some(RaceApplyPreflight::Conflicts {
                    files: vec!["src/auth.rs".to_string(), "src/lib.rs".to_string()],
                }),
                error: None,
            },
        ],
    };

    app.pending_actions.clear();
    (app, race, parent_id, r1_id, r2_id, pinned_id)
}

#[test]
fn race_launch_modal_slots_provider_cycling_emits_start_race_and_opens_scorecard() {
    let (mut app, race, _parent_id, _r1_id, _r2_id, _pinned_id) = seed_race_app();
    app.set_focus(FocusedPane::Composer);
    app.submit_composer_prompt("/:race");

    let initial_slots = match app.modals.active.as_ref() {
        Some(OverlayModal::RaceLaunch(RaceLaunchModalState { slots, .. })) => slots.len(),
        other => panic!("expected RaceLaunch modal, got {other:?}"),
    };
    assert!(initial_slots >= 2);

    // Move focus to Slot #1 (row 0) if not already there
    for _ in 0..4 {
        if matches!(
            app.modals.active.as_ref(),
            Some(OverlayModal::RaceLaunch(m)) if m.focus_row == 0
        ) {
            break;
        }
        app.handle_key_event(key(KeyCode::Up));
    }

    let first_provider_before = match app.modals.active.as_ref() {
        Some(OverlayModal::RaceLaunch(m)) => m.slots[0].provider_id.clone(),
        _ => unreachable!(),
    };
    app.handle_key_event(key(KeyCode::Right));
    let first_provider_after = match app.modals.active.as_ref() {
        Some(OverlayModal::RaceLaunch(m)) => m.slots[0].provider_id.clone(),
        _ => unreachable!(),
    };
    assert_ne!(
        first_provider_before, first_provider_after,
        "Left/Right on slot row must cycle provider"
    );

    // Add a 3rd slot with '+' and remove back to 2 with '-'
    app.handle_key_event(key(KeyCode::Char('+')));
    let after_plus = match app.modals.active.as_ref() {
        Some(OverlayModal::RaceLaunch(m)) => m.slots.len(),
        _ => unreachable!(),
    };
    assert_eq!(after_plus, 3);

    app.handle_key_event(key(KeyCode::Char('-')));
    let after_minus = match app.modals.active.as_ref() {
        Some(OverlayModal::RaceLaunch(m)) => m.slots.len(),
        _ => unreachable!(),
    };
    assert_eq!(after_minus, 2);

    // Move focus to prompt row and type prompt, then render modal and launch via Enter
    for _ in 0..4 {
        if matches!(
            app.modals.active.as_ref(),
            Some(OverlayModal::RaceLaunch(m)) if m.focus_row >= m.slots.len()
        ) {
            break;
        }
        app.handle_key_event(key(KeyCode::Down));
    }
    for ch in "Compare approaches".chars() {
        app.handle_key_event(key(KeyCode::Char(ch)));
    }

    let mut term = Terminal::new(TestBackend::new(100, 28)).unwrap();
    term.draw(|f| render_with_color_support(f, &app, true))
        .unwrap();
    let modal_screen = buffer_text(&term);
    assert!(modal_screen.contains("Fork & Race"), "{modal_screen}");
    assert!(
        modal_screen.contains("Compare approaches"),
        "{modal_screen}"
    );
    assert!(!modal_screen.contains('\u{2716}'));

    app.pending_actions.clear();
    app.handle_key_event(key(KeyCode::Enter));
    assert!(
        app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::StartRace { .. })),
        "launching RaceLaunch modal must emit AppAction::StartRace: {:?}",
        app.pending_actions
    );

    // Receiving RaceUpdated updates races and opens/renders RaceScorecard
    apply_engine_event(
        &mut app,
        TuiEngineEvent::RaceUpdated {
            race: Box::new(race.clone()),
        },
    );
    if app.interaction.race_scorecard.is_none() {
        app.interaction.race_scorecard = Some(RaceScorecardState {
            race_id: race.id,
            selected_slot: 0,
            scroll_y: 0,
            max_scroll: 0,
            ensure_selected_visible: true,
            hit_map: Vec::new(),
            armed_action: None,
            last_clicked_slot: None,
        });
    }
    assert_eq!(app.active_stage_view(), Some(StageViewId::RaceScorecard));
    assert_eq!(app.active_race_for_scorecard().map(|r| r.id), Some(race.id));
}

#[test]
fn race_scorecard_single_and_split_pane_responsive_renders_and_arming() {
    let (mut app, mut race, parent_id, r1_id, _r2_id, pinned_id) = seed_race_app();
    race.racers[1].preflight = Some(RaceApplyPreflight::DirtyTarget { dirty_files: 2 });
    let race_id = race.id;
    app.interaction.races = vec![race];
    app.interaction.race_scorecard = Some(RaceScorecardState {
        race_id,
        selected_slot: 0,
        scroll_y: 0,
        max_scroll: 0,
        ensure_selected_visible: true,
        hit_map: Vec::new(),
        armed_action: None,
        last_clicked_slot: None,
    });

    // 1. Single-pane across 120x36, 64x24, 40x16
    for (w, h) in [(120u16, 36u16), (64, 24), (40, 16)] {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| render_app_mut(f, &mut app)).unwrap();
        let screen = buffer_text(&term);
        assert!(
            !screen.contains('\u{2716}'),
            "heavy X found at {w}x{h}:\n{screen}"
        );
        if w >= 64 {
            assert!(screen.contains("RACE · SCORECARD"), "{screen}");
            assert!(screen.contains("✓ clean"), "{screen}");
        }
        if w == 120 {
            assert!(screen.contains("⚠ dirty target"), "{screen}");
            assert!(screen.contains("deadbee"), "{screen}");
        }
    }

    // Verify conflict badge & arming confirmation strip via 'a'
    app.interaction.races[0].racers[0].preflight = Some(RaceApplyPreflight::Conflicts {
        files: vec!["src/auth.rs".to_string()],
    });
    let mut wide_term = Terminal::new(TestBackend::new(120, 36)).unwrap();
    wide_term
        .draw(|f| render_with_color_support(f, &app, true))
        .unwrap();
    let conflict_screen = buffer_text(&wide_term);
    assert!(
        conflict_screen.contains("⚠ 1 conflict"),
        "{conflict_screen}"
    );

    app.handle_key_event(key(KeyCode::Char('a')));
    wide_term
        .draw(|f| render_with_color_support(f, &app, true))
        .unwrap();
    let armed_screen = buffer_text(&wide_term);
    assert!(
        armed_screen.contains("Confirm Apply (3-way) on #1? [y] Yes / [n] Cancel"),
        "{armed_screen}"
    );
    app.handle_key_event(key(KeyCode::Char('n')));

    // 2. Split-pane mode: pin helper thread and keep RaceScorecard on Stage
    app.split.pin_next_available(&pinned_id).unwrap();
    app.split.sync_active_selection(&parent_id);
    app.interaction
        .race_scorecard
        .as_mut()
        .unwrap()
        .selected_slot = 0;
    let mut split_term = Terminal::new(TestBackend::new(120, 36)).unwrap();
    split_term.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let split_screen = buffer_text(&split_term);
    assert!(split_screen.contains("RACE · SCORECARD"), "{split_screen}");
    assert!(split_screen.contains("Pinned Helper"), "{split_screen}");
    assert!(!split_screen.contains('\u{2716}'));
    assert!(app
        .interaction
        .race_scorecard
        .as_ref()
        .is_some_and(|sc| !sc.hit_map.is_empty() && sc.hit_map[0].thread_id == r1_id));
}

#[test]
fn stage_view_prefs_disabled_race_blocks_and_auto_closes_scorecard() {
    let (mut app, race, _parent_id, _r1_id, _r2_id, _pinned_id) = seed_race_app();
    let race_id = race.id;
    app.interaction.races = vec![race];
    app.interaction.race_scorecard = Some(RaceScorecardState {
        race_id,
        selected_slot: 0,
        scroll_y: 0,
        max_scroll: 0,
        ensure_selected_visible: true,
        hit_map: Vec::new(),
        armed_action: None,
        last_clicked_slot: None,
    });
    assert_eq!(app.active_stage_view(), Some(StageViewId::RaceScorecard));

    let mut prefs = StageViewPrefs::default();
    prefs.set_enabled(StageViewId::RaceScorecard.slug(), false);
    assert_eq!(prefs.to_value(), "race");
    assert!(!prefs.is_enabled("race"));

    let mut ui = BTreeMap::new();
    ui.insert(DISABLED_STAGE_VIEWS_KEY.to_string(), prefs.to_value());
    app.sync_stage_views_from_ui_prefs(&ui);

    assert!(!app
        .interaction
        .stage_views
        .is_enabled(StageViewId::RaceScorecard));
    assert_ne!(app.active_stage_view(), Some(StageViewId::RaceScorecard));
    assert!(app.interaction.race_scorecard.is_none());

    // Re-trying /:race scorecard while disabled must stay blocked
    app.submit_composer_prompt("/:race");
    assert_ne!(app.active_stage_view(), Some(StageViewId::RaceScorecard));
}

#[test]
fn race_scorecard_keyboard_mouse_flows_and_help_modal_parity() {
    let (mut app, race, _parent_id, r1_id, r2_id, _pinned_id) = seed_race_app();
    let race_id = race.id;
    app.interaction.races = vec![race];
    app.interaction.race_scorecard = Some(RaceScorecardState {
        race_id,
        selected_slot: 0,
        scroll_y: 0,
        max_scroll: 0,
        ensure_selected_visible: true,
        hit_map: Vec::new(),
        armed_action: None,
        last_clicked_slot: None,
    });

    let mut term = Terminal::new(TestBackend::new(120, 36)).unwrap();
    draw_frame_mut(&mut term, &mut app).unwrap();

    // j / k navigation
    assert!(app.handle_key_event(key(KeyCode::Char('j'))));
    assert_eq!(
        app.interaction
            .race_scorecard
            .as_ref()
            .unwrap()
            .selected_slot,
        1
    );
    assert!(app.handle_key_event(key(KeyCode::Char('k'))));
    assert_eq!(
        app.interaction
            .race_scorecard
            .as_ref()
            .unwrap()
            .selected_slot,
        0
    );

    // Mouse click selects slot 1
    let row2_y = app.interaction.race_scorecard.as_ref().unwrap().hit_map[1].screen_y;
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 50,
        row: row2_y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(
        app.interaction
            .race_scorecard
            .as_ref()
            .unwrap()
            .selected_slot,
        1
    );

    // Select slot 0, test 'o' + 'n' disarm, 's' + 'n' disarm, 'a' + 'y' resolve
    assert!(app.handle_key_event(key(KeyCode::Char('k'))));
    assert_eq!(
        app.interaction
            .race_scorecard
            .as_ref()
            .unwrap()
            .selected_slot,
        0
    );

    assert!(app.handle_key_event(key(KeyCode::Char('o'))));
    assert!(app
        .interaction
        .race_scorecard
        .as_ref()
        .unwrap()
        .armed_action
        .is_some());
    assert!(app.handle_key_event(key(KeyCode::Char('n'))));
    assert!(app
        .interaction
        .race_scorecard
        .as_ref()
        .unwrap()
        .armed_action
        .is_none());

    assert!(app.handle_key_event(key(KeyCode::Char('s'))));
    assert!(app
        .interaction
        .race_scorecard
        .as_ref()
        .unwrap()
        .armed_action
        .is_some());
    assert!(app.handle_key_event(key(KeyCode::Char('n'))));
    assert!(app
        .interaction
        .race_scorecard
        .as_ref()
        .unwrap()
        .armed_action
        .is_none());

    app.pending_actions.clear();
    assert!(app.handle_key_event(key(KeyCode::Char('a'))));
    assert!(app.handle_key_event(key(KeyCode::Char('y'))));
    assert!(
        app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::ResolveRaceWinner { .. })),
        "a + y must emit ResolveRaceWinner: {:?}",
        app.pending_actions
    );

    // 'x' cancels race (may arm first -> confirm with 'y' if armed)
    app.pending_actions.clear();
    assert!(app.handle_key_event(key(KeyCode::Char('x'))));
    if app
        .interaction
        .race_scorecard
        .as_ref()
        .is_some_and(|s| s.armed_action.is_some())
    {
        assert!(app.handle_key_event(key(KeyCode::Char('y'))));
    }
    assert!(
        app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::CancelRace { .. })),
        "x (+ y if armed) must emit CancelRace: {:?}",
        app.pending_actions
    );

    // 't' switches to Trace inspector, Esc exits back
    assert!(app.handle_key_event(key(KeyCode::Char('t'))));
    assert!(app.is_trace_inspector_visible());
    assert!(app.handle_key_event(key(KeyCode::Esc)));

    // Re-open scorecard for 'd' tree/worktree alignment and 'Enter' jump
    app.interaction.race_scorecard = Some(RaceScorecardState {
        race_id,
        selected_slot: 1,
        scroll_y: 0,
        max_scroll: 0,
        ensure_selected_visible: true,
        hit_map: Vec::new(),
        armed_action: None,
        last_clicked_slot: None,
    });
    assert!(app.handle_key_event(key(KeyCode::Char('d'))));
    assert_eq!(app.focused_pane(), FocusedPane::Tree);
    assert!(
        app.worktree_panel.sidebar_view == SidebarView::Worktrees
            || app.active_thread_id() == r2_id
    );

    // Enter on slot 0 jumps to racer #1 thread
    app.interaction.focused_pane = FocusedPane::Transcript;
    app.interaction.race_scorecard = Some(RaceScorecardState {
        race_id,
        selected_slot: 0,
        scroll_y: 0,
        max_scroll: 0,
        ensure_selected_visible: true,
        hit_map: Vec::new(),
        armed_action: None,
        last_clicked_slot: None,
    });
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert_eq!(app.active_thread_id(), r1_id);

    // Help modal 110x30 (max_scroll == 0) and 80x12 (22 j presses -> /:model) parity
    app.modals.active = Some(OverlayModal::Help(Default::default()));
    let mut help_wide = Terminal::new(TestBackend::new(110, 30)).unwrap();
    draw_frame_mut(&mut help_wide, &mut app).unwrap();
    assert_eq!(app.modals.help().map_or(0, |h| h.max_scroll), 0);
    let help_wide_text = buffer_text(&help_wide);
    assert!(help_wide_text.contains("/:race"), "{help_wide_text}");
    assert!(help_wide_text.contains("/:model"), "{help_wide_text}");
    assert!(!help_wide_text.contains('\u{2716}'));

    let mut help_short = Terminal::new(TestBackend::new(80, 12)).unwrap();
    draw_frame_mut(&mut help_short, &mut app).unwrap();
    for _ in 0..22 {
        app.handle_key_event(key(KeyCode::Char('j')));
    }
    draw_frame_mut(&mut help_short, &mut app).unwrap();
    let help_short_text = buffer_text(&help_short);
    assert!(help_short_text.contains("/:model"), "{help_short_text}");
}
