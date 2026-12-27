use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use grein_core::model::{NodeId, ThreadId};
use grein_core::prefs::DISABLED_STAGE_VIEWS_KEY;
use grein_core::{
    RaceApplyPreflight, RaceId, RaceResolutionMode, RaceSnapshot, RaceStatus, RacerSnapshot,
    RacerStatus, ThreadKind,
};
use ratatui::layout::{Position, Rect};

use super::race_modal::parse_race_command_args;
use super::race_modal::RaceCommand;
use super::*;
use crate::engine_port::{AgentProviderInfo, ThreadMeta, TuiEngineEvent};
use crate::runner::{apply_engine_event, rebuild_tree_nodes};
use crate::stage_views::StageViewId;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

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

fn make_provider(id: &str, name: &str, available: bool, is_default: bool) -> AgentProviderInfo {
    AgentProviderInfo {
        id: id.to_string(),
        plugin_id: id.to_string(),
        display_name: name.to_string(),
        kind: "acp".to_string(),
        available,
        executable: available.then(|| id.to_string()),
        is_default,
        install_hint: None,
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
    racer_a: RacerSnapshot,
    racer_b: RacerSnapshot,
    status: RaceStatus,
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
        created_at_ms: 1_700_000_000_000,
        resolved_at_ms: None,
        racers: vec![racer_a, racer_b],
    }
}

#[test]
fn race_launch_modal_slot_add_remove_and_provider_cycling() {
    let mut app = App::new();
    app.set_agent_providers(vec![
        make_provider("claude", "Claude", true, true),
        make_provider("codex", "Codex", true, false),
        make_provider("gemini", "Gemini", true, false),
    ]);
    app.thread_store.threads = vec![make_thread("t1", "Main")];
    app.thread_store
        .thread_meta
        .insert("t1".to_string(), make_meta("t1", ThreadKind::Agent, None));
    app.thread_store.active_thread_id = "t1".to_string();

    app.open_race_launch_modal(None, None);
    let modal = app.race_launch().expect("race launch modal open");
    assert_eq!(modal.slots.len(), 2);
    assert_eq!(modal.slots[0].provider_id, "claude");
    assert_eq!(modal.slots[1].provider_id, "codex");
    assert_eq!(modal.focus_row, 2);

    // Move focus to slot 0 and cycle provider forward/backward
    assert!(app.handle_key_event(key(KeyCode::Tab)));
    assert_eq!(app.race_launch().unwrap().focus_row, 0);
    assert!(app.handle_key_event(key(KeyCode::Right)));
    assert_eq!(app.race_launch().unwrap().slots[0].provider_id, "codex");
    assert!(app.handle_key_event(key(KeyCode::Left)));
    assert_eq!(app.race_launch().unwrap().slots[0].provider_id, "claude");

    // Cycle effort
    assert!(app.handle_key_event(key(KeyCode::Char('e'))));
    assert_eq!(
        app.race_launch().unwrap().slots[0]
            .effort_override
            .as_deref(),
        Some("low")
    );

    // Add 3rd slot with '+', refuse 4th slot
    assert!(app.handle_key_event(key(KeyCode::Char('+'))));
    assert_eq!(app.race_launch().unwrap().slots.len(), 3);
    assert!(app.handle_key_event(key(KeyCode::Char('+'))));
    assert_eq!(app.race_launch().unwrap().slots.len(), 3);

    // Remove slot with '-', refuse dropping below 2
    assert!(app.handle_key_event(key(KeyCode::Char('-'))));
    assert_eq!(app.race_launch().unwrap().slots.len(), 2);
    assert!(app.handle_key_event(key(KeyCode::Char('-'))));
    assert_eq!(app.race_launch().unwrap().slots.len(), 2);

    // Empty prompt blocks submission and focuses prompt row
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert!(app.race_launch().is_some());
    assert_eq!(app.race_launch().unwrap().focus_row, 2);
    assert!(app.pending_actions.is_empty());

    // Enter prompt and submit StartRace
    assert!(app.handle_paste_event("Compare approaches"));
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert!(app.race_launch().is_none());
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::StartRace {
            parent_thread_id,
            prompt,
            racers,
        }) if parent_thread_id == "t1" && prompt == "Compare approaches" && racers.len() == 2
    ));
}

#[test]
fn race_launch_modal_utf8_prompt_editing_stays_char_boundary_safe() {
    let mut app = App::new();
    app.thread_store.threads = vec![make_thread("t1", "Main")];
    app.thread_store
        .thread_meta
        .insert("t1".to_string(), make_meta("t1", ThreadKind::Agent, None));
    app.thread_store.active_thread_id = "t1".to_string();

    app.open_race_launch_modal(None, None);
    assert!(app.handle_paste_event("🦀日本語\ntest"));
    let modal = app.race_launch().expect("modal open");
    assert_eq!(modal.prompt, "🦀日本語test");
    assert!(modal.prompt.is_char_boundary(modal.cursor));

    // Move left across multi-byte chars and delete/insert cleanly
    for _ in 0..5 {
        assert!(app.handle_key_event(key(KeyCode::Left)));
    }
    let modal = app.race_launch().unwrap();
    assert!(modal.prompt.is_char_boundary(modal.cursor));

    assert!(app.handle_key_event(key(KeyCode::Backspace)));
    assert!(app.handle_key_event(key(KeyCode::Char('é'))));
    assert!(app.handle_key_event(key(KeyCode::Home)));
    assert_eq!(app.race_launch().unwrap().cursor, 0);
    assert!(app.handle_key_event(key(KeyCode::End)));
    let modal = app.race_launch().unwrap();
    assert_eq!(modal.cursor, modal.prompt.len());
    assert!(modal.prompt.is_char_boundary(modal.cursor));
}

#[test]
fn race_command_parsing_and_palette_entries() {
    assert_eq!(parse_race_command_args(""), Ok(RaceCommand::ToggleOrOpen));
    assert_eq!(parse_race_command_args(" open "), Ok(RaceCommand::Open));
    assert_eq!(parse_race_command_args("close"), Ok(RaceCommand::Close));
    assert_eq!(parse_race_command_args("cancel"), Ok(RaceCommand::Cancel));
    assert_eq!(
        parse_race_command_args("new Refactor router"),
        Ok(RaceCommand::Launch {
            providers: None,
            prompt: "Refactor router".to_string(),
        })
    );
    assert_eq!(
        parse_race_command_args("--providers claude,codex,gemini Optimize SQL"),
        Ok(RaceCommand::Launch {
            providers: Some(vec![
                "claude".to_string(),
                "codex".to_string(),
                "gemini".to_string(),
            ]),
            prompt: "Optimize SQL".to_string(),
        })
    );
    assert_eq!(
        parse_race_command_args("--providers=claude,codex"),
        Ok(RaceCommand::Launch {
            providers: Some(vec!["claude".to_string(), "codex".to_string()]),
            prompt: String::new(),
        })
    );
    assert!(parse_race_command_args("--providers claude").is_err());
    assert!(parse_race_command_args("--providers a,b,c,d").is_err());
    assert!(parse_race_command_args("--providers").is_err());

    let mut app = App::new();
    app.set_agent_providers(vec![
        make_provider("claude", "Claude", true, true),
        make_provider("codex", "Codex", true, false),
    ]);
    app.thread_store.threads = vec![make_thread("t1", "Main")];
    app.thread_store
        .thread_meta
        .insert("t1".to_string(), make_meta("t1", ThreadKind::Agent, None));
    app.thread_store.active_thread_id = "t1".to_string();

    // Palette includes command spec + named entries
    app.open_command_palette("race");
    let entries = app.palette_entries();
    assert!(entries.iter().any(|e| e.name == "race"));
    assert!(entries.iter().any(|e| e.name == "Start Fork-and-Race"));
    assert!(entries.iter().any(|e| e.name == "Open Race Scorecard"));
    app.modals.active = None;

    // Executing /:race --providers claude,codex Fix bug launches StartRace directly
    assert!(app.execute_slash_command("/race --providers claude,codex Fix bug", false));
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::StartRace {
            parent_thread_id,
            prompt,
            racers,
        }) if parent_thread_id == "t1"
            && prompt == "Fix bug"
            && racers.len() == 2
            && racers[0].provider_id.as_deref() == Some("claude")
            && racers[1].provider_id.as_deref() == Some("codex")
    ));

    // Arg candidates for /:race
    let cands = resolve_arg_candidates(&app, &[":race"]);
    assert!(cands.contains(&"open".to_string()));
    assert!(cands.contains(&"new".to_string()));
    assert!(cands.contains(&"--providers".to_string()));
}

#[test]
fn race_scorecard_navigation_dirty_target_arming_and_resolution_keys() {
    let mut app = App::new();
    let parent_id = ThreadId::new_v7();
    let racer_a_id = ThreadId::new_v7();
    let racer_b_id = ThreadId::new_v7();
    let parent_str = parent_id.to_string();
    let a_str = racer_a_id.to_string();
    let b_str = racer_b_id.to_string();

    app.thread_store.threads = vec![
        make_thread(&parent_str, "Parent"),
        make_thread(&a_str, "Racer A"),
        make_thread(&b_str, "Racer B"),
    ];
    for (id, parent) in [
        (&parent_str, None),
        (&a_str, Some(parent_str.as_str())),
        (&b_str, Some(parent_str.as_str())),
    ] {
        app.thread_store
            .thread_meta
            .insert(id.clone(), make_meta(id, ThreadKind::Agent, parent));
    }
    app.thread_store.active_thread_id = parent_str.clone();

    let race = make_race(
        parent_id,
        make_racer(
            0,
            racer_a_id,
            "claude",
            RacerStatus::Completed,
            Some(RaceApplyPreflight::DirtyTarget { dirty_files: 2 }),
        ),
        make_racer(
            1,
            racer_b_id,
            "codex",
            RacerStatus::Completed,
            Some(RaceApplyPreflight::Clean),
        ),
        RaceStatus::Ready,
    );
    let race_id = race.id;
    apply_engine_event(
        &mut app,
        TuiEngineEvent::RaceUpdated {
            race: Box::new(race),
        },
    );
    assert_eq!(app.interaction.races.len(), 1);

    app.open_race_scorecard(Some(race_id));
    assert!(app.is_race_scorecard_visible());
    assert_eq!(app.active_stage_view(), Some(StageViewId::RaceScorecard));

    // Dirty target requires explicit two-step y confirmation
    assert!(app.handle_key_event(key(KeyCode::Char('a'))));
    let armed = app
        .interaction
        .race_scorecard
        .as_ref()
        .and_then(|s| s.armed_action.as_ref())
        .expect("armed action");
    assert_eq!(armed.mode, RaceResolutionMode::Apply);
    assert!(!armed.allow_dirty_target);
    assert!(armed.requires_dirty_override);
    assert!(app.pending_actions.is_empty());

    // First 'y' arms dirty override without dispatching
    assert!(app.handle_key_event(key(KeyCode::Char('y'))));
    let armed = app
        .interaction
        .race_scorecard
        .as_ref()
        .and_then(|s| s.armed_action.as_ref())
        .expect("still armed");
    assert!(armed.allow_dirty_target);
    assert!(app.pending_actions.is_empty());

    // Second 'y' dispatches ResolveRaceWinner with allow_dirty_target = true
    assert!(app.handle_key_event(key(KeyCode::Char('y'))));
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::ResolveRaceWinner {
            race_id: rid,
            winner_thread_id,
            mode: RaceResolutionMode::Apply,
            allow_dirty_target: true,
            prune_losers: true,
        }) if rid == race_id && winner_thread_id == a_str
    ));

    // Navigate down to slot 1 clears armed_action, 'r' emits preflight, 'o' + 'n' disarms
    assert!(app.handle_key_event(key(KeyCode::Char('o'))));
    assert!(app
        .interaction
        .race_scorecard
        .as_ref()
        .unwrap()
        .armed_action
        .is_some());
    assert!(app.handle_key_event(key(KeyCode::Down)));
    assert_eq!(
        app.interaction
            .race_scorecard
            .as_ref()
            .unwrap()
            .selected_slot,
        1
    );
    assert!(app
        .interaction
        .race_scorecard
        .as_ref()
        .unwrap()
        .armed_action
        .is_none());

    assert!(app.handle_key_event(key(KeyCode::Char('r'))));
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::PreflightRaceWinner {
            race_id: rid,
            winner_thread_id,
        }) if rid == race_id && winner_thread_id == b_str
    ));

    // 's' Keep arms, 'n' disarms; 'x' Cancel arms, 'y' emits CancelRace
    assert!(app.handle_key_event(key(KeyCode::Char('s'))));
    assert!(app.handle_key_event(key(KeyCode::Char('n'))));
    assert!(app.pending_actions.is_empty());
    assert!(app
        .interaction
        .race_scorecard
        .as_ref()
        .unwrap()
        .armed_action
        .is_none());

    assert!(app.handle_key_event(key(KeyCode::Char('x'))));
    assert!(app.handle_key_event(key(KeyCode::Char('y'))));
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::CancelRace { race_id: rid }) if rid == race_id
    ));

    // First Esc disarms if armed, second Esc closes scorecard
    assert!(app.handle_key_event(key(KeyCode::Char('o'))));
    assert!(app.handle_key_event(key(KeyCode::Esc)));
    assert!(app.is_race_scorecard_visible());
    assert!(app
        .interaction
        .race_scorecard
        .as_ref()
        .unwrap()
        .armed_action
        .is_none());
    assert!(app.handle_key_event(key(KeyCode::Esc)));
    assert!(!app.is_race_scorecard_visible());

    // Reopen and press Enter to jump to slot 1 transcript
    app.open_race_scorecard(Some(race_id));
    assert!(app.handle_key_event(key(KeyCode::Char('j'))));
    assert!(app.handle_key_event(key(KeyCode::Enter)));
    assert!(!app.is_race_scorecard_visible());
    assert_eq!(app.thread_store.active_thread_id, b_str);
    assert_eq!(app.interaction.focused_pane, FocusedPane::Composer);
}

#[test]
fn race_scorecard_d_syncs_tree_cursor_and_t_opens_trace() {
    let mut app = App::new();
    let parent_id = ThreadId::new_v7();
    let racer_a_id = ThreadId::new_v7();
    let racer_b_id = ThreadId::new_v7();
    let p_str = parent_id.to_string();
    let a_str = racer_a_id.to_string();
    let b_str = racer_b_id.to_string();

    app.thread_store.threads = vec![
        make_thread(&p_str, "Parent"),
        make_thread(&a_str, "Racer A"),
        make_thread(&b_str, "Racer B"),
    ];
    let mut m_a = make_meta(&a_str, ThreadKind::Agent, Some(&p_str));
    m_a.cwd = Some("/tmp/wt-claude".to_string());
    m_a.git_branch = Some("race/claude".to_string());
    let mut m_b = make_meta(&b_str, ThreadKind::Agent, Some(&p_str));
    m_b.cwd = Some("/tmp/wt-codex".to_string());
    m_b.git_branch = Some("race/codex".to_string());
    app.thread_store
        .thread_meta
        .insert(p_str.clone(), make_meta(&p_str, ThreadKind::Agent, None));
    app.thread_store.thread_meta.insert(a_str.clone(), m_a);
    app.thread_store.thread_meta.insert(b_str.clone(), m_b);
    app.thread_store.active_thread_id = p_str.clone();
    app.thread_store.collapsed_threads.insert(p_str.clone());
    rebuild_tree_nodes(&mut app);
    app.thread_store.tree.select_index(0);

    let race = make_race(
        parent_id,
        make_racer(0, racer_a_id, "claude", RacerStatus::Completed, None),
        make_racer(1, racer_b_id, "codex", RacerStatus::Completed, None),
        RaceStatus::Ready,
    );
    let race_id = race.id;
    app.upsert_race_snapshot(race);
    app.open_race_scorecard(Some(race_id));
    app.pending_actions.clear();

    // Move to slot 1 and press 'd' -> unfolds parent, syncs tree cursor to Racer B BEFORE opening worktree view
    assert!(app.handle_key_event(key(KeyCode::Down)));
    assert!(app.handle_key_event(key(KeyCode::Char('d'))));
    assert!(!app.is_race_scorecard_visible());
    assert_eq!(app.thread_store.active_thread_id, b_str);
    assert_eq!(app.selected_tree_thread_info().0, b_str);
    assert_eq!(app.worktree_panel.sidebar_view, SidebarView::Worktrees);
    assert_eq!(
        app.worktree_panel.worktree_diff_path.as_deref(),
        Some("/tmp/wt-codex")
    );
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::FetchWorktreeDiff { path } if path == "/tmp/wt-codex"
    )));

    // Reopen scorecard and press 't' -> opens Trace Inspector on selected racer
    app.open_race_scorecard(Some(race_id));
    app.pending_actions.clear();
    assert!(app.handle_key_event(key(KeyCode::Char('t'))));
    assert!(!app.is_race_scorecard_visible());
    assert!(app.is_trace_inspector_visible());
    assert_eq!(
        app.interaction
            .trace_inspector
            .as_ref()
            .map(|t| t.thread_id.as_str()),
        Some(a_str.as_str())
    );
    assert!(app.pending_actions.iter().any(|a| matches!(
        a,
        AppAction::FetchExecutionTrace { thread_id } if thread_id == &a_str
    )));
}

#[test]
fn stage_view_prefs_race_opt_out_and_hidden_layout_preservation() {
    let mut app = App::new();
    let parent_id = ThreadId::new_v7();
    let racer_a_id = ThreadId::new_v7();
    let racer_b_id = ThreadId::new_v7();
    let p_str = parent_id.to_string();
    let a_str = racer_a_id.to_string();
    let b_str = racer_b_id.to_string();
    app.thread_store.threads = vec![
        make_thread(&p_str, "Parent"),
        make_thread(&a_str, "Racer A"),
        make_thread(&b_str, "Racer B"),
    ];
    app.thread_store
        .thread_meta
        .insert(p_str.clone(), make_meta(&p_str, ThreadKind::Agent, None));
    app.thread_store.thread_meta.insert(
        a_str.clone(),
        make_meta(&a_str, ThreadKind::Agent, Some(&p_str)),
    );
    app.thread_store.thread_meta.insert(
        b_str.clone(),
        make_meta(&b_str, ThreadKind::Agent, Some(&p_str)),
    );
    app.thread_store.active_thread_id = p_str;
    rebuild_tree_nodes(&mut app);

    let race = make_race(
        parent_id,
        make_racer(0, racer_a_id, "claude", RacerStatus::Running, None),
        make_racer(1, racer_b_id, "codex", RacerStatus::Running, None),
        RaceStatus::Running,
    );
    let race_id = race.id;
    app.upsert_race_snapshot(race);

    // Disable "race" in StageViewPrefs -> blocks opening
    let mut ui = BTreeMap::new();
    ui.insert(DISABLED_STAGE_VIEWS_KEY.to_string(), "race".to_string());
    app.sync_stage_views_from_ui_prefs(&ui);
    assert!(!app
        .interaction
        .stage_views
        .is_enabled(StageViewId::RaceScorecard));
    app.open_race_scorecard(Some(race_id));
    assert!(!app.is_race_scorecard_visible());
    assert!(app.interaction.status_notice.is_some());

    // Re-enable -> opens, then disabling auto-closes
    ui.insert(DISABLED_STAGE_VIEWS_KEY.to_string(), String::new());
    app.sync_stage_views_from_ui_prefs(&ui);
    app.open_race_scorecard(Some(race_id));
    assert!(app.is_race_scorecard_visible());

    app.apply_race_scorecard_layout(
        Some(12),
        7,
        vec![RaceHitRow {
            screen_y: 6,
            slot: 1,
            thread_id: b_str.clone(),
        }],
    );

    // Hidden frame (max_scroll = None) preserves scroll_y, max_scroll, and hit_map
    app.apply_race_scorecard_layout(None, 0, Vec::new());
    let sc = app.interaction.race_scorecard.as_ref().expect("scorecard");
    assert_eq!(sc.max_scroll, 12);
    assert_eq!(sc.scroll_y, 7);
    assert_eq!(sc.hit_map.len(), 1);

    // Mouse single-click selects slot 1, double-click jumps to racer B
    assert!(app.handle_race_scorecard_press(Position::new(10, 6)));
    assert_eq!(
        app.interaction
            .race_scorecard
            .as_ref()
            .unwrap()
            .selected_slot,
        1
    );
    assert!(app.is_race_scorecard_visible());
    assert!(app.handle_race_scorecard_press(Position::new(10, 6)));
    assert!(!app.is_race_scorecard_visible());
    assert_eq!(app.thread_store.active_thread_id, b_str);

    // Re-open then disable via StageViewPrefs -> auto-closes
    app.open_race_scorecard(Some(race_id));
    assert!(app.is_race_scorecard_visible());
    ui.insert(
        DISABLED_STAGE_VIEWS_KEY.to_string(),
        "race-scorecard".to_string(),
    );
    app.sync_stage_views_from_ui_prefs(&ui);
    assert!(!app.is_race_scorecard_visible());

    // Wheel scroll over tree resets scorecard
    ui.insert(DISABLED_STAGE_VIEWS_KEY.to_string(), String::new());
    app.sync_stage_views_from_ui_prefs(&ui);
    app.open_race_scorecard(Some(race_id));
    assert!(app.is_race_scorecard_visible());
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
    assert!(!app.is_race_scorecard_visible());
}
