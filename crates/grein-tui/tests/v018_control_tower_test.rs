use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::{ThreadKind, WorktreeDiffStat};
use grein_tui::app::{App, AppAction, FocusedPane, SidebarView};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, PermissionOption, SubagentSnapshot, SubagentStatus,
    ThreadMeta, TuiEngineEvent,
};
use grein_tui::runner::{
    apply_engine_event, apply_hydrated_session, apply_reconnected_session, draw_frame_mut,
};
use grein_tui::stage_views::StageViewId;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn render_rect(terminal: &Terminal<TestBackend>, rect: ratatui::layout::Rect) -> String {
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in rect.y..rect.y.saturating_add(rect.height).min(buf.area.height) {
        for x in rect.x..rect.x.saturating_add(rect.width).min(buf.area.width) {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn render_text(terminal: &Terminal<TestBackend>) -> String {
    render_rect(terminal, terminal.backend().buffer().area)
}

fn seed_fleet_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "g-root".to_string(),
                    title: "Platform".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "g-nested".to_string(),
                    title: "API".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t1".to_string(),
                    title: "Primary Idle".to_string(),
                    agent_provider: Some("claude".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t2".to_string(),
                    title: "Deploy Worker".to_string(),
                    agent_provider: Some("agy".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t3".to_string(),
                    title: "Refactor Sub".to_string(),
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
                    thread_id: "g-root".to_string(),
                    kind: ThreadKind::Group,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "g-nested".to_string(),
                    kind: ThreadKind::Group,
                    parent_thread_id: Some("g-root".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t1".to_string(),
                    parent_thread_id: Some("g-root".to_string()),
                    agent_provider: Some("claude".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t2".to_string(),
                    parent_thread_id: Some("g-nested".to_string()),
                    agent_provider: Some("agy".to_string()),
                    profile_badge: Some("PROD".to_string()),
                    profile_badge_tone: Some("error".to_string()),
                    profile_prompt_on_enter: true,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t3".to_string(),
                    agent_provider: Some("codex".to_string()),
                    ..ThreadMeta::default()
                },
            ],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PermissionRequested {
            request_id: "req-prod-1".to_string(),
            description: "bash: kubectl apply -f k8s/".to_string(),
            thread_id: Some("t2".to_string()),
            tool_name: Some("bash".to_string()),
            options: vec![
                PermissionOption {
                    option_id: "once".to_string(),
                    name: "Allow once".to_string(),
                    kind: "allow_once".to_string(),
                },
                PermissionOption {
                    option_id: "always".to_string(),
                    name: "Allow always".to_string(),
                    kind: "allow_always".to_string(),
                },
                PermissionOption {
                    option_id: "deny".to_string(),
                    name: "Deny".to_string(),
                    kind: "reject_once".to_string(),
                },
            ],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "t3".to_string(),
            subagent: SubagentSnapshot {
                id: "sa-1".to_string(),
                role: "Auditor".to_string(),
                agent_type: "research".to_string(),
                model: None,
                activity: Some("reading".to_string()),
                status: SubagentStatus::Running,
                started_at_ms: 100,
                completed_at_ms: None,
            },
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t3".to_string(),
            billed_tokens: Some(4_200),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::WorktreeDiffStatsUpdated {
            stats: vec![WorktreeDiffStat {
                thread_id: "t2".to_string(),
                branch: Some("feat/deploy".to_string()),
                files_changed: 3,
                insertions: 48,
                deletions: 7,
                dirty: true,
            }],
        },
    );
    app.pending_actions.clear();
    app
}

#[test]
fn control_tower_e2e_renders_fleet_triages_permission_and_preserves_split_focus() {
    let mut app = seed_fleet_app();
    let mut term = Terminal::new(TestBackend::new(128, 28)).expect("terminal");

    assert!(app.handle_key_event(KeyEvent::new(
        KeyCode::Char('G'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT
    )));
    assert!(app.is_control_tower_visible());

    draw_frame_mut(&mut term, &mut app).expect("draw tower");
    let frame = render_text(&term);
    assert!(frame.contains("◈ Control Tower · Workspace"), "{frame}");
    assert!(!frame.contains("Stage · ◈ Control Tower"), "{frame}");
    assert!(frame.contains("TOWER · LIVE"), "{frame}");
    assert_eq!(frame.matches("[Filter: Recent]").count(), 1, "{frame}");
    assert!(frame.contains("+1 quiet (f: All)"), "{frame}");
    let modal_rect = app.control_tower_modal_rect().expect("modal rect");
    let recent_modal_frame = render_rect(&term, modal_rect);
    assert!(
        recent_modal_frame.contains("Deploy Worker"),
        "{recent_modal_frame}"
    );
    assert!(
        !recent_modal_frame.contains("Primary Idle"),
        "{recent_modal_frame}"
    );
    assert!(frame.contains("+48 -7"), "{frame}");
    assert!(frame.contains("4.2k"), "{frame}");
    assert!(frame.contains("[PROD]"), "{frame}");
    assert!(frame.contains("kubectl apply -f k8s/"), "{frame}");
    assert!(!frame.contains('\u{2716}'));

    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE)));
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE)));
    draw_frame_mut(&mut term, &mut app).expect("draw tower all");
    let all_frame = render_text(&term);
    assert_eq!(all_frame.matches("[Filter: All]").count(), 1, "{all_frame}");
    assert!(!all_frame.contains("quiet (f: All)"), "{all_frame}");

    let modal_frame = render_rect(&term, modal_rect);
    let pos_prod = modal_frame.find("Deploy Worker").expect("prod row");
    let pos_idle = modal_frame.find("Primary Idle").expect("idle row");
    assert!(
        pos_prod < pos_idle,
        "attention row must sort above idle row"
    );

    app.expire_tower_selection_grace_for_test();
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)));
    draw_frame_mut(&mut term, &mut app).expect("draw armed");
    let armed_frame = render_text(&term);
    assert!(armed_frame.contains("Confirm [PROD]"), "{armed_frame}");
    assert!(
        !app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::ResolvePermissionDecision(_))),
        "first y on protected profile must arm without executing"
    );

    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)));
    assert!(
        app.pending_actions
            .iter()
            .any(|a| matches!(a, AppAction::ResolvePermissionDecision(_))),
        "second y must emit permission decision"
    );

    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE)));
    assert!(app.is_trace_inspector_visible());
    assert!(!app.is_control_tower_visible());

    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    assert_eq!(app.interaction.focused_pane, FocusedPane::Composer);
    assert!(!app.should_quit);
}

#[test]
fn group_overview_renders_recursive_descendants_and_mouse_click_selects_tower_row() {
    let mut app = seed_fleet_app();
    let mut term = Terminal::new(TestBackend::new(112, 24)).expect("terminal");

    app.switch_thread("g-root".to_string());
    draw_frame_mut(&mut term, &mut app).expect("draw group overview");
    let group_frame = render_text(&term);
    assert!(
        group_frame.contains("Group Overview: Platform"),
        "{group_frame}"
    );
    assert!(group_frame.contains("Contains: 2 agents"), "{group_frame}");
    assert!(
        group_frame.contains("Deploy Worker"),
        "nested group descendant should render in Group Overview: {group_frame}"
    );
    assert!(group_frame.contains("Primary Idle"), "{group_frame}");

    app.switch_thread("t1".to_string());
    app.interaction.focused_pane = FocusedPane::Tree;
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE)));
    assert!(app.is_control_tower_visible());

    draw_frame_mut(&mut term, &mut app).expect("draw tower for click");
    let tower_state = app.interaction.control_tower.as_ref().expect("tower open");
    let hit = tower_state.hit_map.get(1).expect("second hit row").clone();
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 60,
        row: hit.screen_y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(
        app.interaction
            .control_tower
            .as_ref()
            .and_then(|t| t.selected_thread_id.as_deref()),
        Some(hit.thread_id.as_str())
    );
}

#[test]
fn control_tower_render_syncs_selected_thread_id_and_preserves_scroll_and_tokens() {
    assert_eq!(
        StageViewId::ControlTower.descriptor().footer_hint,
        "Enter jump · y/a/n approve · t trace · f filter · Esc close"
    );

    let mut app = seed_fleet_app();
    app.switch_thread("t3");
    app.touch_thread_activity("t1");
    let mut term = Terminal::new(TestBackend::new(128, 12)).expect("terminal");

    assert!(app.handle_key_event(KeyEvent::new(
        KeyCode::Char('G'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT
    )));

    // Move selection to t1 ("Primary Idle", currently last row), then force a background
    // permission on t1 so t1 jumps to row 0 while tower.selected_row is still stale at 2.
    assert!(app.handle_key_event(KeyEvent::new(KeyCode::End, KeyModifiers::NONE)));
    assert_eq!(
        app.interaction
            .control_tower
            .as_ref()
            .and_then(|t| t.selected_thread_id.as_deref()),
        Some("t1")
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PermissionRequested {
            request_id: "req-t1-jump".to_string(),
            description: "bash: git diff --stat".to_string(),
            thread_id: Some("t1".to_string()),
            tool_name: Some("bash".to_string()),
            options: Vec::new(),
        },
    );
    draw_frame_mut(&mut term, &mut app).expect("draw synced tower");
    let synced_frame = render_text(&term);
    assert!(
        synced_frame.contains("git diff --stat"),
        "bottom strip must follow selected_thread_id t1 even if selected_row was stale:\n{synced_frame}"
    );

    // Temporarily hide Control Tower behind Worktrees diff preview and verify scroll/hit_map persist.
    if let Some(ref mut tower) = app.interaction.control_tower {
        tower.scroll_y = 2;
        tower.max_scroll = 5;
    }
    let saved_hits = app
        .interaction
        .control_tower
        .as_ref()
        .expect("tower")
        .hit_map
        .len();
    assert!(saved_hits > 0);
    app.interaction.focused_pane = FocusedPane::Tree;
    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    draw_frame_mut(&mut term, &mut app).expect("draw worktree diff hiding tower");
    let tower_after = app.interaction.control_tower.as_ref().expect("tower kept");
    assert_eq!(tower_after.scroll_y, 2);
    assert_eq!(tower_after.max_scroll, 5);
    assert_eq!(tower_after.hit_map.len(), saved_hits);

    // Verify reconnect preserves billed tokens on surviving threads.
    assert_eq!(
        app.thread_store.thread_billed_tokens.get("t3"),
        Some(&4_200)
    );
    apply_reconnected_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "t1".to_string(),
                    title: "Primary Idle".to_string(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t3".to_string(),
                    title: "Refactor Sub".to_string(),
                    ..HydratedThread::default()
                },
            ],
        },
        Vec::new(),
    );
    assert_eq!(
        app.thread_store.thread_billed_tokens.get("t3"),
        Some(&4_200)
    );
}

#[test]
fn control_tower_renders_as_wide_modal_over_split_panes_and_handles_outside_click() {
    let mut app = seed_fleet_app();
    app.split.pin_next_available("t2").expect("pin t2");
    app.split.sync_active_selection("t1");
    let pinned_slot = app.split.slot_for_thread("t2").expect("t2 slot");
    assert!(app.split.focus_slot(pinned_slot));

    let mut term = Terminal::new(TestBackend::new(128, 32)).expect("terminal");
    assert!(app.handle_key_event(KeyEvent::new(
        KeyCode::Char('G'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT
    )));
    assert!(app.is_control_tower_visible());

    let mut layout_out = None;
    term.draw(|f| {
        layout_out = Some(grein_tui::render::render_frame_with_color_support(
            f, &app, true, true, None,
        ));
    })
    .expect("draw split tower modal");
    let out = layout_out.expect("frame output");
    let modal_rect = out.tower_modal_rect.expect("tower modal rect");
    let split_panes = out.split_rendered_panes.as_ref().expect("split panes");
    let stage_pane = split_panes
        .iter()
        .find(|p| !p.is_pinned)
        .expect("stage pane");
    assert!(
        modal_rect.width > stage_pane.outer_rect.width,
        "modal ({modal_rect:?}) should be wider than stage pane ({:?})",
        stage_pane.outer_rect
    );
    assert!(split_panes.iter().all(|p| !matches!(
        p.kind,
        grein_tui::split::SplitPaneKind::StageView(StageViewId::ControlTower)
    )));
    assert!(out.cursor_pos.is_none());

    let frame = render_text(&term);
    assert!(frame.contains("◈ Control Tower · Workspace"), "{frame}");
    assert!(!frame.contains("Stage · ◈ Control Tower"), "{frame}");
    assert_eq!(frame.matches("[Filter: Recent]").count(), 1, "{frame}");
    assert!(frame.contains("+1 quiet (f: All)"), "{frame}");

    app.interaction.last_frame_area = Some(out.frame_area);
    app.apply_control_tower_layout(out.tower_max_scroll, out.tower_scroll_y, out.tower_hit_map);

    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(!app.is_control_tower_visible());
    assert_eq!(app.split.focused_pane, pinned_slot);
    assert_eq!(app.thread_store.active_thread_id, "t1");
}
