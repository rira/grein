use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::port::dto::ContextUsage;
use grein_core::ThreadKind;
use grein_tui::app::{App, AppAction, FocusedPane};
use grein_tui::engine_port::{
    HydratedSession, HydratedThread, PtyCell, PtyScreenSnapshot, SubagentSnapshot, SubagentStatus,
    ThreadMeta, TuiEngineEvent,
};
use grein_tui::render::{build_transcript_wrapped_lines_with_meta, render_app};
use grein_tui::runner::{apply_engine_event, apply_hydrated_session, draw_frame_mut};
use grein_tui::theme::{SettingsModalTab, ThemePalette, ThemePreset};
use grein_tui::transcript::{ThreadTranscript, TranscriptBlock};
use ratatui::backend::TestBackend;
use ratatui::style::Modifier;
use ratatui::text::Line;
use ratatui::Terminal;

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn line_text(line: &Line<'_>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

fn lines_text(lines: &[Line<'_>]) -> Vec<String> {
    lines.iter().map(line_text).collect()
}

fn render_screen(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let mut screen = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            screen.push_str(buf[(x, y)].symbol());
        }
        screen.push('\n');
    }
    screen
}

fn seed_agent_app() -> App {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-1".to_string(),
            threads: vec![
                HydratedThread {
                    id: "t-1".to_string(),
                    title: "Main".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t-2".to_string(),
                    title: "Side".to_string(),
                    turns: Vec::new(),
                    custom_name: None,
                    agent_provider: None,
                    ..HydratedThread::default()
                },
            ],
        },
    );
    app
}

#[test]
fn tool_call_upsert_default_collapsed_grouping_and_width_truncation() {
    let mut t = ThreadTranscript::new();
    t.push_user("Inspect repo");

    // start_tool_call with same tool_call_id upserts in active turn instead of duplicating
    t.start_tool_call(Some("tc-1".into()), "bash", None, Some(1_000));
    t.start_tool_call(
        Some("tc-1".into()),
        "bash",
        Some("Run all workspace unit tests cleanly".into()),
        Some(1_000),
    );
    assert_eq!(
        t.blocks
            .iter()
            .filter(|b| matches!(b, TranscriptBlock::ToolCall { .. }))
            .count(),
        1
    );

    // Completed non-error tool call defaults to collapsed: true even for short output
    t.complete_tool_call(Some("tc-1"), "bash", "ok\n", false, Some(2_500));
    match &t.blocks[1] {
        TranscriptBlock::ToolCall {
            collapsed,
            completed,
            is_error,
            summary,
            ..
        } => {
            assert!(*completed);
            assert!(!*is_error);
            assert!(*collapsed);
            assert_eq!(
                summary.as_deref(),
                Some("Run all workspace unit tests cleanly")
            );
        }
        other => panic!("expected ToolCall, got {other:?}"),
    }

    // Single collapsed tool call truncates to 1 row on narrow widths
    let narrow = t.render_lines(36);
    let tool_rows: Vec<String> = lines_text(&narrow)
        .into_iter()
        .filter(|l| l.contains("▶"))
        .collect();
    assert_eq!(tool_rows.len(), 1, "expected 1 compact row: {narrow:?}");
    for line in &narrow {
        assert!(
            line.width() <= 36,
            "line exceeded width 36: {:?}",
            line_text(line)
        );
    }

    // Adding a second contiguous completed collapsed tool call collapses >= 2 into 1 summary row
    t.start_tool_call(
        Some("tc-2".into()),
        "read_file",
        Some("Read Cargo.toml".into()),
        Some(2_500),
    );
    t.complete_tool_call(
        Some("tc-2"),
        "read_file",
        "[package]\nname = \"grein\"",
        false,
        Some(4_000),
    );

    let grouped_lines = t.render_lines(90);
    let grouped_texts = lines_text(&grouped_lines);
    let summary_rows: Vec<&String> = grouped_texts
        .iter()
        .filter(|l| l.contains("2 tool calls"))
        .collect();
    assert_eq!(
        summary_rows.len(),
        1,
        "expected 1 grouped summary row: {grouped_texts:?}"
    );
    assert!(summary_rows[0].starts_with("▶ ✓ 2 tool calls"));
    assert!(summary_rows[0].contains("Run all workspace unit tests cleanly"));
    assert!(summary_rows[0].contains("Read Cargo.toml"));
    assert!(summary_rows[0].contains("3s"));
    assert!(summary_rows[0].contains("[Ctrl+O]"));
    assert!(
        !grouped_texts.iter().any(|l| l.contains("[package]")),
        "collapsed group must hide individual bodies: {grouped_texts:?}"
    );

    // Narrow grouped summary row still stays 1 line <= width
    let narrow_grouped = t.render_lines(44);
    for line in &narrow_grouped {
        assert!(
            line.width() <= 44,
            "grouped line exceeded width 44: {:?}",
            line_text(line)
        );
    }

    // Ctrl+O expands all tool calls individually
    assert!(t.toggle_all_collapsible());
    let expanded_texts = lines_text(&t.render_lines(90));
    assert!(
        !expanded_texts.iter().any(|l| l.contains("2 tool calls")),
        "expanded view must show individual tool calls: {expanded_texts:?}"
    );
    assert!(expanded_texts.iter().any(|l| l.contains("▼ ✓ bash")));
    assert!(expanded_texts.iter().any(|l| l.contains("▼ ✓ read_file")));
    assert!(expanded_texts.iter().any(|l| l.contains("│ [package]")));

    // Second Ctrl+O re-collapses back into 1 grouped summary row
    assert!(!t.toggle_all_collapsible());
    let recollapsed_texts = lines_text(&t.render_lines(90));
    assert!(recollapsed_texts
        .iter()
        .any(|l| l.starts_with("▶ ✓ 2 tool calls")));

    // Failed tool call stays visible (collapsed: false)
    t.start_tool_call(
        Some("tc-err".into()),
        "write_file",
        Some("Write config".into()),
        Some(5_000),
    );
    t.complete_tool_call(
        Some("tc-err"),
        "write_file",
        "permission denied",
        true,
        Some(5_200),
    );
    let with_err_texts = lines_text(&t.render_lines(90));
    assert!(with_err_texts
        .iter()
        .any(|l| l.contains("▶ ✓ 2 tool calls")));
    assert!(with_err_texts
        .iter()
        .any(|l| l.contains("▼ ✗ write_file (Write config)")));
    assert!(with_err_texts
        .iter()
        .any(|l| l.contains("│ permission denied")));
}

#[test]
fn engine_tool_events_do_not_dump_raw_stdout_into_active_transcript_md_and_preserve_line_meta() {
    let mut app = seed_agent_app();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolInvoked {
            thread_id: "t-1".to_string(),
            tool_name: "bash".to_string(),
            tool_call_id: Some("c1".to_string()),
            summary: Some("Run cargo test".to_string()),
            started_at_ms: Some(1_000),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolResult {
            thread_id: "t-1".to_string(),
            tool_name: "bash".to_string(),
            output: "RAW_STDOUT_SECRET_LINE_1\nRAW_STDOUT_SECRET_LINE_2\n".to_string(),
            tool_call_id: Some("c1".to_string()),
            is_error: false,
            completed_at_ms: Some(2_000),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolInvoked {
            thread_id: "t-1".to_string(),
            tool_name: "read_file".to_string(),
            tool_call_id: Some("c2".to_string()),
            summary: Some("Read src/main.rs".to_string()),
            started_at_ms: Some(2_000),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolResult {
            thread_id: "t-1".to_string(),
            tool_name: "read_file".to_string(),
            output: "fn main() {}\n".to_string(),
            tool_call_id: Some("c2".to_string()),
            is_error: false,
            completed_at_ms: Some(3_000),
        },
    );

    assert!(
        !app.thread_store
            .active_transcript_md
            .contains("RAW_STDOUT_SECRET_LINE_1"),
        "raw tool stdout must not be dumped into active_transcript_md: {}",
        app.thread_store.active_transcript_md
    );

    let (lines, meta) = build_transcript_wrapped_lines_with_meta(&app, "t-1", 60);
    assert_eq!(lines.len(), meta.len());
    assert_eq!(lines.len(), 1);
    assert!(!meta[0].soft_wrapped);

    // Ctrl+O expands and LineMeta remains 1:1
    app.set_focus(FocusedPane::Composer);
    assert!(app.handle_key_event(ctrl('o')));
    let (exp_lines, exp_meta) = build_transcript_wrapped_lines_with_meta(&app, "t-1", 60);
    assert_eq!(exp_lines.len(), exp_meta.len());
    assert!(exp_lines
        .iter()
        .any(|l| line_text(l).contains("RAW_STDOUT_SECRET_LINE_1")));
}

#[test]
fn context_usage_gauge_colors_usage_command_and_cleanup() {
    let mut app = seed_agent_app();
    let palette = ThemePalette::from_preset(ThemePreset::TokyoNight);
    app.ui_prefs.theme_palette = palette.clone();

    // Before any usage reported: /usage and /context report "No context usage reported yet"
    app.submit_composer_prompt("/:usage");
    assert_eq!(
        app.interaction.status_notice.as_deref(),
        Some("No context usage reported yet")
    );
    assert!(app.thread_store.thread_blocks["t-1"]
        .full_plain_text()
        .contains("No context usage reported yet"));

    // < 70% -> theme.muted
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ContextUsageUpdated {
            thread_id: "t-1".to_string(),
            usage: ContextUsage::new(42_000, 200_000),
        },
    );
    let mut terminal = Terminal::new(TestBackend::new(130, 24)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen = render_screen(&terminal);
    assert!(screen.contains("ctx 42k/200k (21%)"), "{screen}");

    let footer_row = 22u16;
    let buf = terminal.backend().buffer();
    let row_str: String = (0..130).map(|x| buf[(x, footer_row)].symbol()).collect();
    let col = row_str[..row_str.find("ctx 42k/200k (21%)").unwrap()]
        .chars()
        .count() as u16;
    assert_eq!(buf[(col, footer_row)].fg, palette.muted);

    // /context command displays stats
    app.submit_composer_prompt("/:context");
    assert!(app
        .interaction
        .status_notice
        .as_deref()
        .is_some_and(|s| s.contains("42k") && s.contains("200k") && s.contains("21%")));

    // 70..90% -> theme.warning
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ContextUsageUpdated {
            thread_id: "t-1".to_string(),
            usage: ContextUsage::new(150_000, 200_000),
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let buf = terminal.backend().buffer();
    let row_str: String = (0..130).map(|x| buf[(x, footer_row)].symbol()).collect();
    let col = row_str[..row_str.find("ctx 150k/200k (75%)").unwrap()]
        .chars()
        .count() as u16;
    assert_eq!(buf[(col, footer_row)].fg, palette.warning);

    // >= 90% -> theme.error + BOLD
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ContextUsageUpdated {
            thread_id: "t-1".to_string(),
            usage: ContextUsage::new(188_000, 200_000),
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let buf = terminal.backend().buffer();
    let row_str: String = (0..130).map(|x| buf[(x, footer_row)].symbol()).collect();
    let col = row_str[..row_str.find("ctx 188k/200k (94%)").unwrap()]
        .chars()
        .count() as u16;
    assert_eq!(buf[(col, footer_row)].fg, palette.error);
    assert!(buf[(col, footer_row)].modifier.contains(Modifier::BOLD));

    // Narrow/medium terminal prioritizes "· N subagents" when subagent_count > 0
    app.ui_prefs.chrome_visibility.show_subagents = true;
    app.interaction.status_notice = None;
    apply_engine_event(
        &mut app,
        TuiEngineEvent::SubagentUpdated {
            thread_id: "t-1".to_string(),
            subagent: SubagentSnapshot {
                id: "sa-1".to_string(),
                role: "Research".to_string(),
                agent_type: "research".to_string(),
                model: Some("claude-sonnet-4".to_string()),
                activity: Some("reading".to_string()),
                status: SubagentStatus::Running,
                started_at_ms: 0,
                completed_at_ms: None,
            },
        },
    );
    let mut medium_term = Terminal::new(TestBackend::new(72, 24)).unwrap();
    draw_frame_mut(&mut medium_term, &mut app).unwrap();
    let medium_screen = render_screen(&medium_term);
    assert!(
        medium_screen.contains("· 1 active subagent")
            || medium_screen.contains("1 active subagent"),
        "expected subagent count prioritized on medium terminal:\n{medium_screen}"
    );

    // ThreadDeleted cleans up thread_context_usage
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ContextUsageUpdated {
            thread_id: "t-2".to_string(),
            usage: ContextUsage::new(10_000, 100_000),
        },
    );
    assert!(app.thread_store.thread_context_usage.contains_key("t-2"));
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadDeleted {
            thread_id: "t-2".to_string(),
            next_active_thread_id: "t-1".to_string(),
        },
    );
    assert!(!app.thread_store.thread_context_usage.contains_key("t-2"));
}

#[test]
fn status_bar_omits_default_placeholders_handles_groups_and_no_live_badge() {
    let mut app = seed_agent_app();
    app.ui_prefs.chrome_visibility.show_subagents = true;
    let mut terminal = Terminal::new(TestBackend::new(130, 24)).unwrap();

    // Default/empty mode & model -> omitted completely (no "agent · default", no double " · ")
    apply_engine_event(
        &mut app,
        TuiEngineEvent::AgentMetaUpdated {
            thread_id: "t-1".to_string(),
            model: Some("default".to_string()),
            mode: Some("agent".to_string()),
            effort: None,
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let default_screen = render_screen(&terminal);
    let default_lines: Vec<&str> = default_screen.lines().collect();
    let composer_footer = default_lines[default_lines.len() - 2];
    let last_line = default_lines[default_lines.len() - 1];
    assert!(
        !composer_footer.contains("agent · default"),
        "{composer_footer}"
    );
    assert!(!composer_footer.contains("· ·"), "{composer_footer}");
    assert!(composer_footer.contains("✓ idle"), "{composer_footer}");
    assert!(last_line.contains("0 subagents"), "{last_line}");

    // Explicit non-default mode and concrete model still render
    apply_engine_event(
        &mut app,
        TuiEngineEvent::AgentMetaUpdated {
            thread_id: "t-1".to_string(),
            model: Some("claude-sonnet-4".to_string()),
            mode: Some("plan".to_string()),
            effort: None,
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let explicit_screen = render_screen(&terminal);
    assert!(
        explicit_screen.contains("plan · claude-sonnet-4 · ✓ idle"),
        "{explicit_screen}"
    );

    // Group thread: clean GROUP status and no fork banner
    app.thread_store.threads.push(grein_tui::app::ThreadItem {
        id: "t-group".to_string(),
        title: "Backend".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![
                ThreadMeta {
                    thread_id: "t-group".to_string(),
                    parent_thread_id: Some("t-1".to_string()),
                    inherited_turn_count: 5,
                    merged: false,
                    kind: ThreadKind::Group,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t-term".to_string(),
                    parent_thread_id: None,
                    inherited_turn_count: 0,
                    merged: false,
                    kind: ThreadKind::Terminal,
                    cwd: Some("/tmp".to_string()),
                    ..ThreadMeta::default()
                },
            ],
        },
    );
    app.thread_store.threads.push(grein_tui::app::ThreadItem {
        id: "t-term".to_string(),
        title: "Terminal".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    });
    app.switch_thread("t-group");
    app.set_focus(FocusedPane::Composer);
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let group_screen = render_screen(&terminal);
    assert!(
        group_screen.contains("GROUP") && group_screen.contains("group"),
        "{group_screen}"
    );
    assert!(!group_screen.contains("✓ idle"), "{group_screen}");
    assert!(!group_screen.contains("0 subagents"), "{group_screen}");
    assert!(!group_screen.contains("Forked from"), "{group_screen}");

    // Running terminal omits "● live" in both border and status bar without double " · "
    app.switch_thread("t-term");
    app.set_focus(FocusedPane::Terminal);
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let term_screen = render_screen(&terminal);
    assert!(!term_screen.contains("● live"), "{term_screen}");
    assert!(!term_screen.contains("· ·"), "{term_screen}");
    assert!(term_screen.contains("WRITE · SHELL"), "{term_screen}");

    // Exited terminal shows exit pill
    apply_engine_event(
        &mut app,
        TuiEngineEvent::PtyExited {
            thread_id: "t-term".to_string(),
            exit_code: Some(0),
        },
    );
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let exited_screen = render_screen(&terminal);
    assert!(exited_screen.contains("✓ exit 0"), "{exited_screen}");
}

#[test]
fn slash_commands_term_root_color_and_setting_aliases() {
    let mut app = seed_agent_app();
    app.submit_composer_prompt("/:term --root /tmp/my-root");
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateTerminal {
            parent_thread_id: None,
            cwd: Some(ref cwd),
            ..
        }) if cwd == "/tmp/my-root"
    ));

    app.submit_composer_prompt("/:terminal --root");
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::CreateTerminal {
            parent_thread_id: None,
            cwd: None,
            ..
        })
    ));

    assert!(app.execute_slash_command("/color", false));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Colors
    );
    app.modals.active = None;

    assert!(app.execute_slash_command("/setting", false));
    assert_eq!(
        app.theme_picker().unwrap().active_tab,
        SettingsModalTab::Settings
    );
}

#[test]
fn pty_wide_char_vs16_and_vs15_render_cleanly_without_corruption() {
    let mut app = App::new();
    apply_hydrated_session(
        &mut app,
        &HydratedSession {
            active_thread_id: "t-term".to_string(),
            threads: vec![HydratedThread {
                id: "t-term".to_string(),
                title: "Term".to_string(),
                turns: Vec::new(),
                custom_name: None,
                agent_provider: None,
                ..HydratedThread::default()
            }],
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![ThreadMeta {
                thread_id: "t-term".to_string(),
                kind: ThreadKind::Terminal,
                ..ThreadMeta::default()
            }],
        },
    );

    let mut cells = vec![vec![PtyCell::default(); 20]; 6];
    // Row 0: VS16 \u{2716}\u{fe0f} treated by vt100 as 1-col followed by 'A'
    cells[0][0] = PtyCell {
        contents: "\u{2716}\u{fe0f}".to_string(),
        ..PtyCell::default()
    };
    cells[0][1] = PtyCell {
        contents: "A".to_string(),
        ..PtyCell::default()
    };
    // Row 1: VS15 ❌︎ (\u{274c}\u{fe0e}) treated by vt100 as 2-col (next cell is_wide_continuation), followed by 'B'
    cells[1][0] = PtyCell {
        contents: "\u{274c}\u{fe0e}".to_string(),
        ..PtyCell::default()
    };
    cells[1][1] = PtyCell {
        contents: String::new(),
        is_wide_continuation: true,
        ..PtyCell::default()
    };
    cells[1][2] = PtyCell {
        contents: "B".to_string(),
        ..PtyCell::default()
    };
    // Row 2: Genuine 2-col wide emoji 📦 followed by 'C'
    cells[2][0] = PtyCell {
        contents: "📦".to_string(),
        ..PtyCell::default()
    };
    cells[2][1] = PtyCell {
        contents: String::new(),
        is_wide_continuation: true,
        ..PtyCell::default()
    };
    cells[2][2] = PtyCell {
        contents: "C".to_string(),
        ..PtyCell::default()
    };

    apply_engine_event(
        &mut app,
        TuiEngineEvent::PtyScreenUpdated {
            thread_id: "t-term".to_string(),
            snapshot: PtyScreenSnapshot {
                rows: 6,
                cols: 20,
                cells,
                cursor_row: 0,
                cursor_col: 2,
                ..PtyScreenSnapshot::default()
            },
        },
    );

    app.ui_prefs.sidebar_hidden = true; // inner starts at (0, 1)
    app.set_focus(FocusedPane::Terminal);
    let mut terminal = Terminal::new(TestBackend::new(40, 10)).unwrap();
    terminal
        .draw(|f| {
            render_app(f, &app);
            let frame_buf = f.buffer_mut();
            // Row 0: \u{2716}\u{fe0f} stripped to 1-col \u{2716}, skip=false, followed immediately by 'A' at col 1
            assert_eq!(frame_buf[(0, 1)].symbol(), "\u{2716}");
            assert!(!frame_buf[(0, 1)].skip);
            assert_eq!(frame_buf[(1, 1)].symbol(), "A");
            assert!(!frame_buf[(1, 1)].skip);

            // Row 1: VS15 ❌︎ renders at col 0, col 1 explicitly cleared to " " with skip=false, 'B' at col 2
            assert_eq!(frame_buf[(0, 2)].symbol(), "\u{274c}\u{fe0e}");
            assert!(!frame_buf[(0, 2)].skip);
            assert_eq!(frame_buf[(1, 2)].symbol(), " ");
            assert!(!frame_buf[(1, 2)].skip);
            assert_eq!(frame_buf[(2, 2)].symbol(), "B");

            // Row 2: Genuine 2-col 📦 sets col 1 skip=true and preserves 'C' at col 2
            assert_eq!(frame_buf[(0, 3)].symbol(), "📦");
            assert!(!frame_buf[(0, 3)].skip);
            assert!(frame_buf[(1, 3)].skip);
            assert_eq!(frame_buf[(2, 3)].symbol(), "C");
        })
        .unwrap();
    let buf = terminal.backend().buffer();
    assert_eq!(buf[(0, 1)].symbol(), "\u{2716}");
    assert_eq!(buf[(1, 1)].symbol(), "A");
    assert_eq!(buf[(0, 2)].symbol(), "\u{274c}\u{fe0e}");
    assert_eq!(buf[(1, 2)].symbol(), " ");
    assert_eq!(buf[(2, 2)].symbol(), "B");
    assert_eq!(buf[(0, 3)].symbol(), "📦");
    assert_eq!(buf[(2, 3)].symbol(), "C");
}
