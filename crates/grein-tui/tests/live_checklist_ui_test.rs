use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use grein_core::ThreadKind;
use grein_tui::app::{App, FocusedPane};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, PlanEntry, PlanEntryStatus, ThreadMeta, TuiEngineEvent,
};
use grein_tui::render::{compute_app_layout, plan_strip_height};
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, draw_frame_mut, now_epoch_ms};
use grein_tui::transcript::TranscriptBlock;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn render_screen(terminal: &Terminal<TestBackend>) -> String {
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

fn find_row(screen: &str, needle: &str) -> Option<usize> {
    screen.lines().position(|line| line.contains(needle))
}

fn seed_two_agent_and_one_shell_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-a".to_string(),
            threads: vec![
                HydratedThread {
                    id: "t-a".to_string(),
                    title: "Agent A".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t-b".to_string(),
                    title: "Agent B".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t-shell".to_string(),
                    title: "Shell".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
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
                    thread_id: "t-a".to_string(),
                    kind: ThreadKind::Agent,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t-b".to_string(),
                    kind: ThreadKind::Agent,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t-shell".to_string(),
                    parent_thread_id: Some("t-a".to_string()),
                    kind: ThreadKind::Terminal,
                    ..ThreadMeta::default()
                },
            ],
        },
    );
    app
}

fn make_plan_entries(statuses: [PlanEntryStatus; 4]) -> Vec<PlanEntry> {
    vec![
        PlanEntry {
            content: "Inspect codebase".to_string(),
            status: statuses[0],
            priority: None,
        },
        PlanEntry {
            content: "Implement renderer".to_string(),
            status: statuses[1],
            priority: None,
        },
        PlanEntry {
            content: "Update mouse hit testing".to_string(),
            status: statuses[2],
            priority: None,
        },
        PlanEntry {
            content: "Run cargo test".to_string(),
            status: statuses[3],
            priority: None,
        },
    ]
}

#[test]
fn idle_agent_and_shell_threads_have_no_plan_strip_area() {
    let mut app = seed_two_agent_and_one_shell_app();
    let area = Rect::new(0, 0, 120, 40);

    assert_eq!(plan_strip_height(&app, false), 0);
    let agent_layout = compute_app_layout(&app, area, 0, false);
    assert_eq!(agent_layout.plan_strip_area, None);
    assert_eq!(
        agent_layout.transcript_area.y + agent_layout.transcript_area.height,
        agent_layout.composer_area.y
    );

    // Even if a plan/tool were somehow stored, composer_hidden (SHELL thread) hides the strip.
    app.switch_thread("t-shell");
    assert_eq!(plan_strip_height(&app, true), 0);
    let shell_layout = compute_app_layout(&app, area, 0, true);
    assert_eq!(shell_layout.plan_strip_area, None);
}

#[test]
fn live_plan_and_tool_activity_render_progress_spinner_elapsed_and_step_rows() {
    let mut app = seed_two_agent_and_one_shell_app();
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();

    // 0/4 steps initially
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PlanUpdated {
            thread_id: "t-a".to_string(),
            entries: make_plan_entries([
                PlanEntryStatus::InProgress,
                PlanEntryStatus::Pending,
                PlanEntryStatus::Pending,
                PlanEntryStatus::Pending,
            ]),
        },
    );
    let start_ms = now_epoch_ms().saturating_sub(5_000);
    app.thread_store
        .thread_turn_started_ms
        .insert("t-a".to_string(), start_ms);
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolInvoked {
            thread_id: "t-a".to_string(),
            tool_name: "read_file".to_string(),
            tool_call_id: Some("call-1".to_string()),
            summary: Some("reading src/lib.rs".to_string()),
            started_at_ms: Some(start_ms),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolProgress {
            thread_id: "t-a".to_string(),
            tool_call_id: Some("call-1".to_string()),
            tool_name: "read_file".to_string(),
            status: Some("in_progress".to_string()),
            summary: Some("scanning layout.rs".to_string()),
            output: None,
            updated_at_ms: Some(2_000),
        },
    );

    // ToolProgress must update without creating duplicate ToolCall blocks.
    let tool_blocks: Vec<_> = app.thread_store.thread_blocks["t-a"]
        .blocks
        .iter()
        .filter(|b| matches!(b, TranscriptBlock::ToolCall { .. }))
        .collect();
    assert_eq!(tool_blocks.len(), 1);
    assert_eq!(app.thread_store.thread_active_tools["t-a"].len(), 1);
    assert_eq!(
        app.thread_store.thread_active_tools["t-a"][0]
            .summary
            .as_deref(),
        Some("scanning layout.rs")
    );

    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen0 = render_screen(&terminal);
    assert!(screen0.contains("● Running (scanning layout.rs)"));
    assert!(screen0.contains("(ctrl+o to expand)"));
    assert!(screen0.contains("⠋ 0/4 steps · Inspect codebase"));
    let summary_row0 = find_row(&screen0, "⠋ 0/4 steps · Inspect codebase").unwrap();
    let summary_line0 = screen0.lines().nth(summary_row0).unwrap();
    assert!(!summary_line0.contains("(ctrl+o)"));
    assert!(screen0.contains("└ ● Inspect codebase"));
    assert!(screen0.contains("○ Implement renderer"));

    // Verify strip is docked directly above Composer.
    let tool_row = find_row(&screen0, "● Running (scanning layout.rs)").unwrap();
    let last_step_row = find_row(&screen0, "○ Run cargo test").unwrap();
    let composer_prompt_row = find_row(&screen0, "│ᛇ ").unwrap();
    let composer_title_row = composer_prompt_row - 1;
    assert!(tool_row < last_step_row);
    assert_eq!(last_step_row + 1, composer_title_row);

    // Advancing tick_count updates the braille spinner frame.
    app.tick_count = 2;
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen_tick = render_screen(&terminal);
    assert!(screen_tick.contains("⠙ 0/4 steps · Inspect codebase"));

    // Progress to 1/4 steps and finish tool with timestamp.
    let end_ms = start_ms + 3_000;
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolResult {
            thread_id: "t-a".to_string(),
            tool_name: "read_file".to_string(),
            output: "ok".to_string(),
            tool_call_id: Some("call-1".to_string()),
            is_error: false,
            completed_at_ms: Some(end_ms),
        },
    );
    assert!(!app.thread_store.thread_active_tools.contains_key("t-a"));
    match &app.thread_store.thread_blocks["t-a"].blocks[0] {
        TranscriptBlock::ToolCall {
            started_at_ms,
            completed_at_ms,
            ..
        } => {
            assert_eq!(*started_at_ms, Some(start_ms));
            assert_eq!(*completed_at_ms, Some(end_ms));
        }
        other => panic!("expected ToolCall, got {other:?}"),
    }

    apply_engine_event(
        &mut app,
        TuiEngineEvent::PlanUpdated {
            thread_id: "t-a".to_string(),
            entries: make_plan_entries([
                PlanEntryStatus::Completed,
                PlanEntryStatus::InProgress,
                PlanEntryStatus::Pending,
                PlanEntryStatus::Pending,
            ]),
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen1 = render_screen(&terminal);
    assert!(!screen1.contains("● Running"));
    assert!(screen1.contains("1/4 steps · Implement renderer"));
    assert!(screen1.contains("└ ✓ Inspect codebase"));
    assert!(screen1.contains("   ● Implement renderer"));
    assert!(screen1.contains("▶ ✓ read_file (scanning layout.rs) · 1 line · 3s  [Ctrl+O]"));

    // Progress to 4/4 steps.
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PlanUpdated {
            thread_id: "t-a".to_string(),
            entries: make_plan_entries([
                PlanEntryStatus::Completed,
                PlanEntryStatus::Completed,
                PlanEntryStatus::Completed,
                PlanEntryStatus::Completed,
            ]),
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen4 = render_screen(&terminal);
    assert!(screen4.contains("✓ 4/4 steps · done"));
}

#[test]
fn ctrl_o_toggles_checklist_and_turn_completed_collapses_finished_plan() {
    let mut app = seed_two_agent_and_one_shell_app();
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();

    apply_engine_event(
        &mut app,
        TuiEngineEvent::PlanUpdated {
            thread_id: "t-a".to_string(),
            entries: make_plan_entries([
                PlanEntryStatus::Completed,
                PlanEntryStatus::InProgress,
                PlanEntryStatus::Pending,
                PlanEntryStatus::Pending,
            ]),
        },
    );
    app.set_focus(FocusedPane::Composer);
    assert!(!app.thread_store.thread_plan_collapsed["t-a"]);

    // Collapse with Ctrl+O
    assert!(app.handle_key_event(ctrl('o')));
    assert!(app.thread_store.thread_plan_collapsed["t-a"]);
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Collapsed plan checklist")
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let collapsed_screen = render_screen(&terminal);
    assert!(collapsed_screen.contains("1/4 steps · Implement renderer"));
    assert!(collapsed_screen.contains("  (ctrl+o)"));
    assert!(!collapsed_screen.contains("└ ✓ Inspect codebase"));
    assert!(!collapsed_screen.contains("   ● Implement renderer"));

    // Expand with Ctrl+O
    assert!(app.handle_key_event(ctrl('o')));
    assert!(!app.thread_store.thread_plan_collapsed["t-a"]);
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Expanded plan checklist")
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let expanded_screen = render_screen(&terminal);
    assert!(expanded_screen.contains("└ ✓ Inspect codebase"));
    assert!(expanded_screen.contains("   ● Implement renderer"));

    // Complete all steps and finish turn -> auto-collapses to 1-line summary
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PlanUpdated {
            thread_id: "t-a".to_string(),
            entries: make_plan_entries([
                PlanEntryStatus::Completed,
                PlanEntryStatus::Completed,
                PlanEntryStatus::Completed,
                PlanEntryStatus::Completed,
            ]),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t-a".to_string(),
            billed_tokens: None,
        },
    );
    assert!(app.thread_store.thread_plan_collapsed["t-a"]);
    assert!(!app.thread_store.thread_active_tools.contains_key("t-a"));
    assert_eq!(plan_strip_height(&app, false), 1);

    // Ctrl+O can still expand the completed summary checklist to inspect steps
    assert!(app.handle_key_event(ctrl('o')));
    assert!(!app.thread_store.thread_plan_collapsed["t-a"]);
    assert_eq!(plan_strip_height(&app, false), 5);
}

#[test]
fn thread_switching_isolates_plans_and_active_tools_and_overflow_caps_at_six_rows() {
    let mut app = seed_two_agent_and_one_shell_app();
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();

    // Thread A gets an 8-step plan + active tool
    let eight_steps: Vec<PlanEntry> = (1..=8)
        .map(|i| PlanEntry {
            content: format!("Step {i}"),
            status: if i == 1 {
                PlanEntryStatus::InProgress
            } else {
                PlanEntryStatus::Pending
            },
            priority: None,
        })
        .collect();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PlanUpdated {
            thread_id: "t-a".to_string(),
            entries: eight_steps,
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolInvoked {
            thread_id: "t-a".to_string(),
            tool_name: "grep".to_string(),
            tool_call_id: Some("g1".to_string()),
            summary: Some("searching foo".to_string()),
            started_at_ms: Some(1_000),
        },
    );

    // 1 tool + 1 summary + 6 visible steps + 1 overflow = 9 rows
    assert_eq!(plan_strip_height(&app, false), 9);
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen_a = render_screen(&terminal);
    assert!(screen_a.contains("0/8 steps · Step 1"));
    assert!(screen_a.contains("… +2 more"));

    // Thread B has its own active tool only (no plan) -> 1 row
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolInvoked {
            thread_id: "t-b".to_string(),
            tool_name: "write_file".to_string(),
            tool_call_id: Some("w1".to_string()),
            summary: Some("saving bar.rs".to_string()),
            started_at_ms: Some(2_000),
        },
    );

    app.switch_thread("t-b");
    assert_eq!(plan_strip_height(&app, false), 1);
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen_b = render_screen(&terminal);
    assert!(screen_b.contains("Running (saving bar.rs)"));
    assert!(!screen_b.contains("0/8 steps"));

    // Thread A state stays intact when switching back
    app.switch_thread("t-a");
    assert_eq!(plan_strip_height(&app, false), 9);
}

#[test]
fn multiline_composer_auto_grow_shifts_plan_strip_and_keeps_transcript_min_height() {
    let mut app = seed_two_agent_and_one_shell_app();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PlanUpdated {
            thread_id: "t-a".to_string(),
            entries: make_plan_entries([
                PlanEntryStatus::Completed,
                PlanEntryStatus::InProgress,
                PlanEntryStatus::Pending,
                PlanEntryStatus::Pending,
            ]),
        },
    );

    let area = Rect::new(0, 0, 100, 20);
    let base_layout = compute_app_layout(&app, area, 0, false);
    let base_plan = base_layout
        .plan_strip_area
        .expect("plan_strip_area present");
    assert_eq!(base_plan.height, 5);
    assert_eq!(base_plan.y + base_plan.height, base_layout.composer_area.y);

    // Type 6 lines into Composer so Composer grows upward.
    app.composer.input_buffer = "l1\nl2\nl3\nl4\nl5\nl6".to_string();
    app.composer.cursor_position = app.composer.input_buffer.len();
    let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen = render_screen(&terminal);

    // Transcript must still retain >= 3 rows (inner >= 1), and plan strip + Composer must both be visible.
    let plan_summary_row = find_row(&screen, "1/4 steps · Implement renderer").unwrap();
    let composer_inner = app.interaction.pane_rects.composer_inner.unwrap();
    let composer_title_row = (composer_inner.y - 1) as usize;
    assert!(plan_summary_row >= 3, "transcript must keep >= 3 rows");
    assert!(composer_title_row > plan_summary_row);

    // Mouse hit-testing in composer_inner must still focus Composer cleanly after auto-grow.
    assert!(composer_inner.y >= composer_title_row as u16);
    app.set_focus(FocusedPane::Tree);
    assert!(app.handle_mouse_event(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: composer_inner.x,
        row: composer_inner.y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.focused_pane(), FocusedPane::Composer);

    // Tiny terminal height must clamp plan_strip_area so transcript_area.height >= 3.
    let tiny = Rect::new(0, 0, 80, 9);
    let tiny_layout = compute_app_layout(&app, tiny, 0, false);
    assert!(tiny_layout.transcript_area.height >= 3);
}

#[test]
fn failed_skipped_empty_plan_cleanup_and_cards_plus_plan_ctrl_o() {
    let mut app = seed_two_agent_and_one_shell_app();
    let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();

    // Failed and Skipped step glyphs render cleanly.
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PlanUpdated {
            thread_id: "t-a".to_string(),
            entries: make_plan_entries([
                PlanEntryStatus::Completed,
                PlanEntryStatus::Failed,
                PlanEntryStatus::Skipped,
                PlanEntryStatus::Pending,
            ]),
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen = render_screen(&terminal);
    assert!(screen.contains("✗ Implement renderer"));
    assert!(screen.contains("– Update mouse hit testing"));

    // Add a collapsible tool card and toggle Ctrl+O: preserves tool/shell card notice while toggling plan.
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolInvoked {
            thread_id: "t-a".to_string(),
            tool_name: "read_file".to_string(),
            tool_call_id: Some("c1".to_string()),
            summary: Some("a.rs".to_string()),
            started_at_ms: None,
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolResult {
            thread_id: "t-a".to_string(),
            tool_name: "read_file".to_string(),
            output: "1\n2\n3\n4\n5\n6".to_string(),
            tool_call_id: Some("c1".to_string()),
            is_error: false,
            completed_at_ms: None,
        },
    );
    app.set_focus(FocusedPane::Composer);
    assert!(app.handle_key_event(ctrl('o')));
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Expanded tool/shell cards")
    );
    assert!(app.thread_store.thread_plan_collapsed["t-a"]);

    assert!(app.handle_key_event(ctrl('o')));
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("Collapsed tool/shell cards")
    );
    assert!(!app.thread_store.thread_plan_collapsed["t-a"]);

    // Empty PlanUpdated removes plan state.
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PlanUpdated {
            thread_id: "t-a".to_string(),
            entries: Vec::new(),
        },
    );
    assert!(!app.thread_store.thread_plans.contains_key("t-a"));
    assert!(!app.thread_store.thread_plan_collapsed.contains_key("t-a"));

    // ThreadDeleted cleans up thread_plans, thread_plan_collapsed, and thread_active_tools.
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PlanUpdated {
            thread_id: "t-b".to_string(),
            entries: make_plan_entries([
                PlanEntryStatus::InProgress,
                PlanEntryStatus::Pending,
                PlanEntryStatus::Pending,
                PlanEntryStatus::Pending,
            ]),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolInvoked {
            thread_id: "t-b".to_string(),
            tool_name: "grep".to_string(),
            tool_call_id: Some("tb1".to_string()),
            summary: Some("q".to_string()),
            started_at_ms: None,
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: "t-b".to_string(),
            next_active_thread_id: "t-a".to_string(),
        },
    );
    assert!(!app.thread_store.thread_plans.contains_key("t-b"));
    assert!(!app.thread_store.thread_plan_collapsed.contains_key("t-b"));
    assert!(!app.thread_store.thread_active_tools.contains_key("t-b"));
}
