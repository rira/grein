use grein_core::{
    LiveThreadPhase, NodeId, RaceApplyPreflight, RaceId, RaceResolutionMode, RaceSnapshot,
    RaceStatus, RacerSnapshot, RacerStatus, ThreadId,
};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

use super::{render_frame_with_color_support, render_with_color_support};
use crate::app::{
    App, ArmedRaceAction, OverlayModal, RaceLaunchModalState, RaceScorecardState, RaceSlotDraft,
    ThreadItem,
};
use crate::engine_port::AgentProviderInfo;
use crate::stage_views::StageViewId;

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    use unicode_width::UnicodeWidthStr;
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        let mut x = 0u16;
        while x < buf.area.width {
            let sym = buf[(x, y)].symbol();
            out.push_str(sym);
            let w = UnicodeWidthStr::width(sym).max(1) as u16;
            x = x.saturating_add(w);
        }
        out.push('\n');
    }
    out
}

fn sample_race_snapshot(
    race_id: RaceId,
    parent_tid: ThreadId,
) -> (RaceSnapshot, ThreadId, ThreadId, ThreadId) {
    let t1 = ThreadId::new_v7();
    let t2 = ThreadId::new_v7();
    let t3 = ThreadId::new_v7();
    let race = RaceSnapshot {
        id: race_id,
        parent_thread_id: parent_tid,
        fork_node_id: NodeId::new_v7(),
        prompt: "Implement 日本語 safe parser & benchmark".to_string(),
        workspace_root: "/repo".to_string(),
        base_cwd: "/repo".to_string(),
        base_ref: Some("abc1234567890".to_string()),
        base_branch: Some("feature/race-🦀".to_string()),
        base_dirty: true,
        status: RaceStatus::Ready,
        winner_thread_id: None,
        resolution_mode: None,
        created_at_ms: 1_700_000_000_000,
        resolved_at_ms: None,
        racers: vec![
            RacerSnapshot {
                slot: 0,
                thread_id: t1,
                provider_id: Some("claude".to_string()),
                model_override: Some("sonnet".to_string()),
                effort_override: Some("high".to_string()),
                label: None,
                worktree_path: Some("/wt/r1".to_string()),
                branch_name: Some("race/r1".to_string()),
                status: RacerStatus::Completed,
                live_phase: None,
                started_at_ms: Some(1_700_000_000_000),
                ended_at_ms: Some(1_700_000_004_200),
                elapsed_ms: Some(4_200),
                files_changed: 3,
                insertions: 48,
                deletions: 7,
                input_tokens: 1_200,
                output_tokens: 450,
                preflight: Some(RaceApplyPreflight::Clean),
                error: None,
            },
            RacerSnapshot {
                slot: 1,
                thread_id: t2,
                provider_id: Some("agy".to_string()),
                model_override: Some("gemini-pro".to_string()),
                effort_override: None,
                label: None,
                worktree_path: Some("/wt/r2".to_string()),
                branch_name: Some("race/r2".to_string()),
                status: RacerStatus::Running,
                live_phase: Some(LiveThreadPhase::RunningTools {
                    primary_name: "cargo".to_string(),
                    summary: Some("test".to_string()),
                    extra_count: 0,
                    live_status: None,
                    elapsed_s: 3,
                }),
                started_at_ms: Some(1_700_000_000_000),
                ended_at_ms: None,
                elapsed_ms: Some(3_100),
                files_changed: 2,
                insertions: 19,
                deletions: 2,
                input_tokens: 900,
                output_tokens: 300,
                preflight: Some(RaceApplyPreflight::Conflicts {
                    files: vec!["src/lib.rs".to_string(), "src/main.rs".to_string()],
                }),
                error: None,
            },
            RacerSnapshot {
                slot: 2,
                thread_id: t3,
                provider_id: Some("codex".to_string()),
                model_override: None,
                effort_override: None,
                label: Some("fallback".to_string()),
                worktree_path: Some("/wt/r3".to_string()),
                branch_name: Some("race/r3".to_string()),
                status: RacerStatus::Failed,
                live_phase: None,
                started_at_ms: Some(1_700_000_000_000),
                ended_at_ms: Some(1_700_000_002_000),
                elapsed_ms: Some(2_000),
                files_changed: 0,
                insertions: 0,
                deletions: 0,
                input_tokens: 300,
                output_tokens: 50,
                preflight: Some(RaceApplyPreflight::DirtyTarget { dirty_files: 2 }),
                error: Some("build error".to_string()),
            },
        ],
    };
    (race, t1, t2, t3)
}

fn seed_scorecard_app(race: RaceSnapshot) -> App {
    let mut app = App::new();
    let parent_id = race.parent_thread_id.to_string();
    app.thread_store.active_thread_id = parent_id.clone();
    app.thread_store.threads = vec![ThreadItem {
        id: parent_id,
        title: "Main".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    }];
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
    app
}

#[test]
fn renders_race_scorecard_via_app_across_breakpoints_with_zero_heavy_x() {
    let race_id = RaceId::new_v7();
    let parent_tid = ThreadId::new_v7();
    let (race, t1, t2, _t3) = sample_race_snapshot(race_id, parent_tid);
    let mut app = seed_scorecard_app(race);

    assert_eq!(app.active_stage_view(), Some(StageViewId::RaceScorecard));

    let mut term = Terminal::new(TestBackend::new(124, 32)).unwrap();
    let mut layout_out = None;
    term.draw(|f| {
        layout_out = Some(render_frame_with_color_support(f, &app, true, false, None));
    })
    .unwrap();
    let out = layout_out.unwrap();
    let screen = buffer_text(&term);

    assert!(screen.contains("RACE · SCORECARD"), "{screen}");
    assert!(screen.contains("feature/race-🦀"), "{screen}");
    assert!(screen.contains("abc1234"), "{screen}");
    assert!(screen.contains("dirty base"), "{screen}");
    assert!(screen.contains("Implement 日本語 safe parser"), "{screen}");
    assert!(screen.contains("#1"), "{screen}");
    assert!(screen.contains("claude · sonnet · high"), "{screen}");
    assert!(screen.contains("+48 -7 (3f)"), "{screen}");
    assert!(screen.contains("1.2k/450"), "{screen}");
    assert!(screen.contains("✓ clean"), "{screen}");
    assert!(screen.contains("⚠ 2 conflicts"), "{screen}");
    assert!(screen.contains("⚠ dirty target"), "{screen}");
    assert!(screen.contains("✗ failed"), "{screen}");
    assert!(!screen.contains('\u{2716}'));
    assert_eq!(out.race_max_scroll, Some(0));
    assert_eq!(out.race_hit_map.len(), 3);
    assert_eq!(out.race_hit_map[0].thread_id, t1.to_string());
    assert_eq!(out.race_hit_map[1].thread_id, t2.to_string());

    // Armed action confirmation strip (clean + dirty override)
    if let Some(ref mut sc) = app.interaction.race_scorecard {
        sc.armed_action = Some(ArmedRaceAction {
            race_id,
            winner_thread_id: t1.to_string(),
            mode: RaceResolutionMode::Apply,
            allow_dirty_target: false,
            requires_dirty_override: false,
        });
    }
    term.draw(|f| render_with_color_support(f, &app, true))
        .unwrap();
    let armed_screen = buffer_text(&term);
    assert!(
        armed_screen.contains("Confirm Apply (3-way) on #1? [y] Yes / [n] Cancel"),
        "{armed_screen}"
    );
    assert!(!armed_screen.contains('\u{2716}'));

    if let Some(ref mut sc) = app.interaction.race_scorecard {
        sc.armed_action = Some(ArmedRaceAction {
            race_id,
            winner_thread_id: t2.to_string(),
            mode: RaceResolutionMode::Apply,
            allow_dirty_target: true,
            requires_dirty_override: true,
        });
    }
    term.draw(|f| render_with_color_support(f, &app, true))
        .unwrap();
    let dirty_armed_screen = buffer_text(&term);
    assert!(
        dirty_armed_screen.contains("Dirty target! Confirm Apply (3-way) on #2 (allow dirty)?"),
        "{dirty_armed_screen}"
    );

    // Narrow breakpoints render safely without panic
    for (w, h) in [(90, 20), (64, 18), (52, 16), (40, 12)] {
        let mut narrow = Terminal::new(TestBackend::new(w, h)).unwrap();
        narrow
            .draw(|f| render_with_color_support(f, &app, false))
            .unwrap();
        let narrow_screen = buffer_text(&narrow);
        assert!(!narrow_screen.contains('\u{2716}'));
    }
}

#[test]
fn clamps_race_scroll_when_viewport_is_short() {
    let race_id = RaceId::new_v7();
    let parent_tid = ThreadId::new_v7();
    let (mut race, _t1, _t2, t3) = sample_race_snapshot(race_id, parent_tid);
    race.racers.push(race.racers[0].clone());
    race.racers[3].slot = 3;
    race.racers[3].thread_id = ThreadId::new_v7();

    let mut app = seed_scorecard_app(race);
    app.ui_prefs.sidebar_hidden = true;
    if let Some(ref mut sc) = app.interaction.race_scorecard {
        sc.selected_slot = 2;
        sc.scroll_y = 0;
        sc.ensure_selected_visible = true;
    }

    // Total height 10: transcript_area height = 9, inner height = 7 -> table_area = 2 rows
    let mut term = Terminal::new(TestBackend::new(90, 10)).unwrap();
    let mut out = None;
    term.draw(|f| {
        out = Some(render_frame_with_color_support(f, &app, true, false, None));
    })
    .unwrap();
    let out = out.unwrap();
    assert!(out.race_max_scroll.is_some_and(|m| m > 0));
    assert!(
        out.race_scroll_y > 0,
        "expected scroll_y to keep slot #3 visible"
    );
    assert!(
        out.race_hit_map
            .iter()
            .any(|h| h.thread_id == t3.to_string()),
        "selected racer #3 must be visible in hit_map: {:?}",
        out.race_hit_map
    );
}

#[test]
fn renders_race_launch_modal_with_utf8_prompt_and_cursor() {
    let mut app = App::new();
    app.ui_prefs.agent_providers = vec![
        AgentProviderInfo {
            id: "claude".to_string(),
            plugin_id: "claude".to_string(),
            display_name: "Claude Code".to_string(),
            kind: "acp".to_string(),
            available: true,
            executable: Some("claude-agent-acp".to_string()),
            is_default: true,
            install_hint: None,
        },
        AgentProviderInfo {
            id: "agy".to_string(),
            plugin_id: "agy".to_string(),
            display_name: "Antigravity".to_string(),
            kind: "acp".to_string(),
            available: true,
            executable: Some("agy".to_string()),
            is_default: false,
            install_hint: None,
        },
    ];
    let prompt = "Refactor 日本語 module".to_string();
    let cursor = prompt.len();
    app.modals.active = Some(OverlayModal::RaceLaunch(RaceLaunchModalState {
        parent_thread_id: "t-1".to_string(),
        parent_title: "Main Workspace".to_string(),
        slots: vec![
            RaceSlotDraft {
                provider_id: "claude".to_string(),
                model_override: Some("sonnet".to_string()),
                effort_override: Some("high".to_string()),
            },
            RaceSlotDraft {
                provider_id: "agy".to_string(),
                model_override: None,
                effort_override: None,
            },
        ],
        prompt,
        cursor,
        focus_row: 2,
    }));

    let mut term = Terminal::new(TestBackend::new(100, 26)).unwrap();
    term.draw(|f| render_with_color_support(f, &app, true))
        .unwrap();
    let screen = buffer_text(&term);
    assert!(screen.contains("Fork & Race"), "{screen}");
    assert!(screen.contains("Main Workspace"), "{screen}");
    assert!(screen.contains("Slot #1"), "{screen}");
    assert!(screen.contains("Claude Code"), "{screen}");
    assert!(screen.contains("Slot #2"), "{screen}");
    assert!(screen.contains("Antigravity"), "{screen}");
    assert!(screen.contains("Refactor 日本語 module"), "{screen}");
    assert!(screen.contains("[+ Add Slot]"), "{screen}");
    assert!(!screen.contains('\u{2716}'));
}
