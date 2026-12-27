use grein_core::{ChromeVisibilityPrefs, ContextUsage, ThreadKind};
use grein_tui::app::{active_shell_label, App, FocusedPane};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, HydratedTurn, PtyScreenSnapshot, SubagentSnapshot,
    SubagentStatus, ThreadMeta, TuiEngineEvent,
};
use grein_tui::render::pane_telemetry::{format_agent_footer_line, format_shell_footer_line};
use grein_tui::render::render_app_mut;
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, draw_frame_mut};
use grein_tui::split::{SlotAssignment, SplitLayout};
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;
use unicode_width::UnicodeWidthStr;

fn row_text(terminal: &Terminal<TestBackend>, y: u16, x0: u16, width: u16) -> String {
    let buf = terminal.backend().buffer();
    (x0..(x0 + width).min(buf.area.width))
        .map(|x| buf[(x, y)].symbol())
        .collect()
}

fn full_screen(terminal: &Terminal<TestBackend>) -> String {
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

fn line_plain(line: &ratatui::text::Line<'_>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

fn seed_rich_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "a1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "a1".to_string(),
                    title: "Agent Alpha".to_string(),
                    turns: vec![HydratedTurn {
                        id: "t1".to_string(),
                        role: "assistant".to_string(),
                        content: "Alpha ready".to_string(),
                    }],
                    custom_name: None,
                    agent_provider: Some("agy".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "a2".to_string(),
                    title: "Agent Beta".to_string(),
                    turns: vec![HydratedTurn {
                        id: "t2".to_string(),
                        role: "assistant".to_string(),
                        content: "Beta ready".to_string(),
                    }],
                    custom_name: None,
                    agent_provider: Some("claude".to_string()),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "s1".to_string(),
                    title: "Shell One".to_string(),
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
                    thread_id: "a1".to_string(),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repos/grein".to_string()),
                    git_branch: Some("feat/alpha".to_string()),
                    git_dirty: 2,
                    agent_provider: Some("agy".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "a2".to_string(),
                    kind: ThreadKind::Agent,
                    cwd: Some("/repos/grein-beta".to_string()),
                    git_branch: Some("feat/beta".to_string()),
                    git_dirty: 0,
                    agent_provider: Some("claude".to_string()),
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "s1".to_string(),
                    kind: ThreadKind::Terminal,
                    cwd: Some("/repos/grein-shell".to_string()),
                    git_branch: Some("fix/shell".to_string()),
                    git_dirty: 1,
                    ..ThreadMeta::default()
                },
            ],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::AgentMetaUpdated {
            thread_id: "a1".to_string(),
            model: Some("Gemini 4 Neon".to_string()),
            mode: Some("Plan".to_string()),
            effort: Some("high".to_string()),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ContextUsageUpdated {
            thread_id: "a1".to_string(),
            usage: ContextUsage::new(42_000, 200_000),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::AgentMetaUpdated {
            thread_id: "a2".to_string(),
            model: Some("claude-opus-4".to_string()),
            mode: Some("code".to_string()),
            effort: Some("medium".to_string()),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ContextUsageUpdated {
            thread_id: "a2".to_string(),
            usage: ContextUsage::new(150_000, 200_000),
        },
    );
    app.thread_store
        .thread_statuses
        .insert("a2".to_string(), "executing".to_string());
    app.thread_store.pty_screens.insert(
        "s1".to_string(),
        PtyScreenSnapshot {
            rows: 20,
            cols: 60,
            scrollback_offset: 4,
            exited: true,
            exit_code: Some(0),
            ..PtyScreenSnapshot::default()
        },
    );
    app
}

#[test]
fn single_pane_puts_agent_telemetry_on_composer_footer_and_keeps_global_status_bar() {
    let mut app = seed_rich_app();
    app.ui_prefs.chrome_visibility.show_subagents = true;
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "a1".to_string(),
            subagent: SubagentSnapshot {
                id: "sa-1".to_string(),
                role: "Inspector".to_string(),
                agent_type: "research".to_string(),
                model: None,
                activity: None,
                status: SubagentStatus::Running,
                started_at_ms: 0,
                completed_at_ms: None,
            },
        },
    );

    let mut terminal = Terminal::new(TestBackend::new(150, 28)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();

    let composer_inner = app
        .interaction
        .pane_rects
        .composer_inner
        .expect("composer inner");
    let transcript_inner = app
        .interaction
        .pane_rects
        .right_inner
        .expect("transcript inner");
    let composer_bottom_row = row_text(&terminal, composer_inner.y + composer_inner.height, 0, 150);
    let transcript_bottom_row = row_text(
        &terminal,
        transcript_inner.y + transcript_inner.height,
        0,
        150,
    );
    let status_row = row_text(&terminal, 27, 0, 150);

    assert!(
        composer_bottom_row.contains("⎇ feat/alpha* · agy · Plan · Gemini 4 Neon · high · ⠋ 1 subagent · 0s · ctx 42k/200k (21%)"),
        "expected full telemetry on Composer bottom border:\n{composer_bottom_row}"
    );
    assert!(
        !transcript_bottom_row.contains("✓ idle")
            && !transcript_bottom_row.contains("ctx 42k/200k")
            && !transcript_bottom_row.contains("Gemini 4 Neon"),
        "focused transcript border must not duplicate Composer telemetry:\n{transcript_bottom_row}"
    );

    assert!(status_row.contains("WRITE · AGENT"), "{status_row}");
    assert!(status_row.contains("1 active subagent"), "{status_row}");
    for moved in [
        "feat/alpha",
        "agy",
        "Plan",
        "Gemini 4 Neon",
        "high",
        "1 subagent",
        "ctx 42k/200k",
    ] {
        assert!(
            !status_row.contains(moved),
            "per-pane telemetry '{moved}' must not remain in global status bar:\n{status_row}"
        );
    }
}

#[test]
fn split_screen_renders_distinct_footers_for_composer_pinned_agent_and_shell() {
    let mut app = seed_rich_app();
    app.ui_prefs.chrome_visibility.show_subagents = true;
    app.split
        .pin_with_assignment(
            "a2",
            SlotAssignment {
                layout: SplitLayout::TwoEqual,
                pin_slot: 0,
                stage_slot: 1,
            },
        )
        .unwrap();
    app.split
        .pin_with_assignment(
            "s1",
            SlotAssignment {
                layout: SplitLayout::ThreeLeftOneRightTwo,
                pin_slot: 1,
                stage_slot: 2,
            },
        )
        .unwrap();
    app.split.sync_active_selection("a1");
    app.set_focus(FocusedPane::Composer);

    let mut terminal = Terminal::new(TestBackend::new(180, 36)).unwrap();
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();

    let status_row = row_text(&terminal, 35, 0, 180);
    assert!(status_row.contains("split 1+2"), "{status_row}");
    assert!(status_row.contains("0 subagents"), "{status_row}");
    assert!(!status_row.contains("ctx "), "{status_row}");
    assert!(!status_row.contains("✓ idle"), "{status_row}");

    // Focused a1: telemetry on Composer bottom border, NOT on a1 transcript border
    let a1_hit = app
        .split
        .rendered_panes
        .iter()
        .find(|h| h.thread_id.as_deref() == Some("a1"))
        .expect("a1 pane");
    let a1_comp_inner = a1_hit.composer_inner.expect("a1 owns composer");
    let a1_comp_footer = row_text(
        &terminal,
        a1_comp_inner.y + a1_comp_inner.height,
        a1_hit.outer_rect.x,
        a1_hit.outer_rect.width,
    );
    assert!(
        a1_comp_footer.contains("Gemini 4 Neon")
            && a1_comp_footer.contains("✓ idle")
            && a1_comp_footer.contains("ctx 42k/200k (21%)"),
        "expected a1 telemetry on focused Composer footer:\n{a1_comp_footer}"
    );
    let a1_trans_inner = a1_hit.content_inner.expect("a1 transcript inner");
    let a1_trans_footer = row_text(
        &terminal,
        a1_trans_inner.y + a1_trans_inner.height,
        a1_hit.outer_rect.x,
        a1_hit.outer_rect.width,
    );
    assert!(
        !a1_trans_footer.contains("ctx 42k/200k"),
        "a1 transcript footer must stay clean while Composer is attached:\n{a1_trans_footer}"
    );

    // Unfocused pinned a2: no composer, telemetry on a2 transcript bottom border
    let a2_hit = app
        .split
        .rendered_panes
        .iter()
        .find(|h| h.thread_id.as_deref() == Some("a2"))
        .expect("a2 pane");
    assert!(a2_hit.composer_inner.is_none());
    let a2_footer = row_text(
        &terminal,
        a2_hit.outer_rect.y + a2_hit.outer_rect.height - 1,
        a2_hit.outer_rect.x,
        a2_hit.outer_rect.width,
    );
    assert!(
        a2_footer.contains("claude-opus-4")
            && a2_footer.contains("waiting")
            && a2_footer.contains("ctx 150k/200k (75%)"),
        "expected a2 telemetry on unfocused pinned transcript footer:\n{a2_footer}"
    );

    // Pinned shell s1: shell telemetry on s1 bottom border
    let s1_hit = app
        .split
        .rendered_panes
        .iter()
        .find(|h| h.thread_id.as_deref() == Some("s1"))
        .expect("s1 pane");
    let s1_footer = row_text(
        &terminal,
        s1_hit.outer_rect.y + s1_hit.outer_rect.height - 1,
        s1_hit.outer_rect.x,
        s1_hit.outer_rect.width,
    );
    assert!(
        s1_footer.contains("⎇ fix/shell*")
            && s1_footer.contains("shell")
            && s1_footer.contains("✓ exit 0")
            && s1_footer.contains("[scroll -4]"),
        "expected shell telemetry on s1 bottom border:\n{s1_footer}"
    );
    let shell_lbl = active_shell_label();
    if !shell_lbl.trim().is_empty() {
        assert!(s1_footer.contains(&shell_lbl), "{s1_footer}");
    }

    // Move focus to a2 -> Composer and its footer move to a2, while a1 moves footer to transcript border
    app.switch_thread("a2");
    app.set_focus(FocusedPane::Composer);
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();

    let a2_focused = app
        .split
        .rendered_panes
        .iter()
        .find(|h| h.thread_id.as_deref() == Some("a2"))
        .unwrap();
    let a2_comp = a2_focused.composer_inner.expect("a2 now owns composer");
    let a2_comp_footer = row_text(
        &terminal,
        a2_comp.y + a2_comp.height,
        a2_focused.outer_rect.x,
        a2_focused.outer_rect.width,
    );
    assert!(a2_comp_footer.contains("claude-opus-4"), "{a2_comp_footer}");

    let a1_unfocused = app
        .split
        .rendered_panes
        .iter()
        .find(|h| h.thread_id.as_deref() == Some("a1"))
        .unwrap();
    assert!(a1_unfocused.composer_inner.is_none());
    let a1_unfocused_footer = row_text(
        &terminal,
        a1_unfocused.outer_rect.y + a1_unfocused.outer_rect.height - 1,
        a1_unfocused.outer_rect.x,
        a1_unfocused.outer_rect.width,
    );
    assert!(
        a1_unfocused_footer.contains("Gemini 4 Neon")
            && a1_unfocused_footer.contains("ctx 42k/200k (21%)"),
        "expected unfocused a1 transcript footer:\n{a1_unfocused_footer}"
    );
    let _ = (Rect::default(), full_screen(&terminal));
}

#[test]
fn narrow_panes_drop_lower_priority_segments_without_mid_token_clipping() {
    let app = seed_rich_app();
    let theme = &app.ui_prefs.theme_palette;

    // Full width fits everything including effort
    let full = format_agent_footer_line(&app, "a1", 120, theme).expect("wide footer");
    let full_txt = line_plain(&full);
    assert!(full_txt.contains("high"), "{full_txt}");
    assert!(full_txt.contains("⎇ feat/alpha*"), "{full_txt}");
    assert!(full_txt.contains("agy"), "{full_txt}");
    assert!(full_txt.contains("Plan"), "{full_txt}");
    assert!(full_txt.contains("Gemini 4 Neon"), "{full_txt}");
    assert!(full_txt.contains("✓ idle"), "{full_txt}");
    assert!(full_txt.contains("ctx 42k/200k (21%)"), "{full_txt}");

    // Medium split width (~64 cols): drops effort & branch, keeps higher-priority tokens whole
    let med = format_agent_footer_line(&app, "a1", 64, theme).expect("64-col footer");
    let med_txt = line_plain(&med);
    assert!(med_txt.width() <= 62, "overflowed 62 budget: {med_txt}");
    assert!(
        !med_txt.contains("high"),
        "effort should drop first: {med_txt}"
    );
    assert!(med_txt.contains("✓ idle"), "{med_txt}");
    assert!(med_txt.contains("ctx 42k/200k (21%)"), "{med_txt}");

    // Narrow split width (34 cols): keeps critical status + ctx cleanly without clipping mid-token
    let narrow = format_agent_footer_line(&app, "a1", 34, theme).expect("34-col footer");
    let narrow_txt = line_plain(&narrow);
    assert!(
        narrow_txt.width() <= 32,
        "overflowed 32 budget: {narrow_txt}"
    );
    assert!(narrow_txt.contains("✓ idle"), "{narrow_txt}");
    assert!(narrow_txt.contains("ctx 42k/200k (21%)"), "{narrow_txt}");
    assert!(!narrow_txt.contains("Gemini"), "{narrow_txt}");

    // Very narrow (20 cols): drops ctx to keep live status cleanly
    let tiny = format_agent_footer_line(&app, "a1", 20, theme).expect("20-col footer");
    let tiny_txt = line_plain(&tiny);
    assert!(tiny_txt.width() <= 18, "overflowed 18 budget: {tiny_txt}");
    assert!(tiny_txt.contains("✓ idle"), "{tiny_txt}");

    // Shell narrow progressive drop
    let shell_narrow = format_shell_footer_line(&app, "s1", 28, theme).expect("28-col shell");
    let shell_txt = line_plain(&shell_narrow);
    assert!(shell_txt.width() <= 26, "overflowed 26 budget: {shell_txt}");
    assert!(shell_txt.contains("[scroll -4]"), "{shell_txt}");
    assert!(shell_txt.contains("✓ exit 0"), "{shell_txt}");
    assert!(!shell_txt.contains("feat/"), "{shell_txt}");
}

#[test]
fn chrome_visibility_toggles_gate_pane_footer_segments_and_global_subagents() {
    let mut app = seed_rich_app();
    let theme = &app.ui_prefs.theme_palette;

    app.ui_prefs.chrome_visibility = ChromeVisibilityPrefs {
        compact_hints: true,
        show_git_branch: false,
        show_provider: false,
        show_mode: false,
        show_model: false,
        show_effort: false,
        show_context_usage: false,
        show_footer_subagents: false,
        show_subagents: false,
        hide_zero_subagents: false,
        ..ChromeVisibilityPrefs::default()
    };

    let agent_line = line_plain(&format_agent_footer_line(&app, "a1", 120, theme).unwrap());
    assert!(agent_line.contains("✓ idle"), "{agent_line}");
    for hidden in ["feat/alpha", "agy", "Plan", "Gemini 4 Neon", "high", "ctx "] {
        assert!(
            !agent_line.contains(hidden),
            "expected {hidden} hidden: {agent_line}"
        );
    }

    let shell_line = line_plain(&format_shell_footer_line(&app, "s1", 120, theme).unwrap());
    assert!(!shell_line.contains("fix/shell"), "{shell_line}");
    assert!(shell_line.contains("shell"), "{shell_line}");
    assert!(shell_line.contains("✓ exit 0"), "{shell_line}");
    assert!(shell_line.contains("[scroll -4]"), "{shell_line}");

    let mut terminal = Terminal::new(TestBackend::new(140, 26)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let status = row_text(&terminal, 25, 0, 140);
    assert!(!status.contains("0 subagents"), "{status}");
}

#[test]
fn help_modal_documents_split_directional_nav_and_explicit_copy_within_110x30() {
    let mut app = App::new();
    app.modals.active = Some(grein_tui::app::OverlayModal::Help(Default::default()));
    let mut terminal = Terminal::new(TestBackend::new(110, 30)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    assert_eq!(
        app.modals.help().map_or(0, |h| h.max_scroll),
        0,
        "help modal must fit 110x30"
    );
    let screen = full_screen(&terminal);
    for expected in [
        "Ctrl+Shift+Arrows",
        "Ctrl+Shift+C",
        "Cmd+C",
        "Ctrl+C",
        "right-click",
    ] {
        assert!(
            screen.contains(expected),
            "help modal missing {expected:?}:\n{screen}"
        );
    }
}

#[test]
fn split_footer_omits_subagent_badge_when_only_terminal_subagents_exist() {
    let mut app = seed_rich_app();
    app.execute_sidebar_command(":pin s1 1");
    assert!(app.split.is_split());
    let theme = app.ui_prefs.theme_palette.clone();

    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "a1".to_string(),
            subagent: SubagentSnapshot {
                id: "sa-done".to_string(),
                role: "Worker".to_string(),
                agent_type: "research".to_string(),
                model: None,
                activity: None,
                status: SubagentStatus::Completed,
                started_at_ms: 100,
                completed_at_ms: Some(500),
            },
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "a1".to_string(),
            subagent: SubagentSnapshot {
                id: "sa-fail".to_string(),
                role: "Broken".to_string(),
                agent_type: "research".to_string(),
                model: None,
                activity: None,
                status: SubagentStatus::Failed,
                started_at_ms: 100,
                completed_at_ms: Some(600),
            },
        },
    );

    let line = line_plain(&format_agent_footer_line(&app, "a1", 120, &theme).expect("footer"));
    assert!(
        !line.contains(" sub"),
        "terminal subagents must not emit a footer badge when running == 0: {line}"
    );
}
