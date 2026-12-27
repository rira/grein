use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use grein_core::blackboard::DecisionLandmark;
use grein_core::model::ThreadId;
use grein_core::port::dto::{ContextUsage, HydratedSession, HydratedThread, HydratedTurn};
use grein_core::ThreadKind;
use grein_tui::app::{App, AppAction, FocusedPane, SidebarMode, SidebarView, ThreadItem};
use grein_tui::engine_port::{ThreadMeta, TuiEngineEvent, WorktreeEntry};
use grein_tui::render::compute_sidebar_width;
use grein_tui::runner::{
    apply_engine_event, apply_hydrated_session, draw_frame_mut, now_epoch_ms, sync_thread_blocks_md,
};
use grein_tui::theme::SettingsModalTab;
use grein_tui::transcript::{ThreadTranscript, TranscriptBlock};
use ratatui::backend::TestBackend;
use ratatui::style::Modifier;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn buffer_row(terminal: &Terminal<TestBackend>, y: u16) -> String {
    let buf = terminal.backend().buffer();
    (0..buf.area.width)
        .map(|x| buf[(x, y)].symbol())
        .collect::<String>()
}

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    (0..buf.area.height)
        .map(|y| buffer_row(terminal, y))
        .collect::<Vec<_>>()
        .join("\n")
}

fn find_substr_col(row: &str, needle: &str) -> Option<u16> {
    let byte_idx = row.find(needle)?;
    Some(row[..byte_idx].chars().count() as u16)
}

fn seed_two_threads(app: &mut App) {
    apply_hydrated_session(
        app,
        &HydratedSession {
            active_thread_id: "t-main".to_string(),
            threads: vec![
                HydratedThread {
                    id: "t-main".to_string(),
                    title: "Main".to_string(),
                    custom_name: None,
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
                HydratedThread {
                    id: "t-branch".to_string(),
                    title: "Auth Fix".to_string(),
                    custom_name: None,
                    agent_provider: None,
                    turns: Vec::new(),
                    ..HydratedThread::default()
                },
            ],
        },
    );
    apply_engine_event(
        app,
        TuiEngineEvent::ThreadMetadataUpdated {
            meta: vec![
                ThreadMeta {
                    thread_id: "t-main".to_string(),
                    kind: ThreadKind::Agent,
                    cwd: Some("/tmp/repo".to_string()),
                    git_branch: Some("main".to_string()),
                    git_remote: Some("org/grein".to_string()),
                    git_dirty: 2,
                    git_added: 14,
                    git_deleted: 5,
                    ..ThreadMeta::default()
                },
                ThreadMeta {
                    thread_id: "t-branch".to_string(),
                    parent_thread_id: Some("t-main".to_string()),
                    kind: ThreadKind::Agent,
                    cwd: Some("/tmp/repo-wt".to_string()),
                    git_branch: Some("feat/auth-jwt".to_string()),
                    git_dirty: 3,
                    git_added: 42,
                    git_deleted: 7,
                    ..ThreadMeta::default()
                },
            ],
        },
    );
}

#[test]
fn diff_stats_render_colored_on_agent_header_worktree_sidebar_and_diff_header() {
    let mut app = App::new();
    seed_two_threads(&mut app);
    app.ui_prefs.sidebar_layout.mode = SidebarMode::Dynamic;

    let mut terminal = Terminal::new(TestBackend::new(140, 26)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();

    let top_row = buffer_row(&terminal, 0);
    assert!(
        top_row.contains("✦ org/grein · +14 -5"),
        "expected +14 -5 on agent pane title, got: {top_row}"
    );
    let add_x = find_substr_col(&top_row, "+14").expect("+14 col");
    let del_x = find_substr_col(&top_row, "-5").expect("-5 col");
    let buf = terminal.backend().buffer();
    assert_eq!(buf[(add_x, 0)].fg, app.ui_prefs.theme_palette.diff_add);
    assert_eq!(buf[(del_x, 0)].fg, app.ui_prefs.theme_palette.diff_del);

    // Clean thread omits +0 -0
    if let Some(m) = app.thread_store.thread_meta.get_mut("t-main") {
        m.git_added = 0;
        m.git_deleted = 0;
    }
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let clean_top = buffer_row(&terminal, 0);
    assert!(!clean_top.contains("+0"), "must omit +0: {clean_top}");
    assert!(!clean_top.contains("-0"), "must omit -0: {clean_top}");

    // Worktrees sidebar row & ⎇ Diff header show colored +N -M, and dynamic sidebar accounts for width
    let clean_wt = WorktreeEntry {
        repo_root: "/tmp/repo".to_string(),
        repo_name: "repo".to_string(),
        path: "/tmp/repo-wt".to_string(),
        branch: Some("feat/auth-jwt".to_string()),
        head_short: None,
        is_primary: false,
        is_detached: false,
        is_grein_managed: true,
        dirty_count: 3,
        added_lines: 0,
        deleted_lines: 0,
        attached_thread_ids: vec!["t-branch".to_string()],
    };
    let mut dirty_wt = clean_wt.clone();
    dirty_wt.added_lines = 128;
    dirty_wt.deleted_lines = 45;

    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    app.worktree_panel.worktrees = vec![clean_wt];
    let width_without_stats = compute_sidebar_width(&app, 200);
    app.worktree_panel.worktrees = vec![dirty_wt];
    let width_with_stats = compute_sidebar_width(&app, 200);
    assert!(
        width_with_stats > width_without_stats,
        "expected dynamic sidebar width to grow for +128 -45 ({width_without_stats} -> {width_with_stats})"
    );

    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    app.set_focus(FocusedPane::Tree);
    app.worktree_panel.worktree_selected_idx = 1;
    app.clamp_worktree_selection();
    app.worktree_panel.worktree_diff_path = Some("/tmp/repo-wt".to_string());
    app.worktree_panel.worktree_diff_preview = "@@ -1,2 +1,2 @@\n-old\n+new\n".to_string();

    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen = buffer_text(&terminal);
    assert!(
        screen.contains("*3 +128 -45"),
        "expected sidebar row diff stats:\n{screen}"
    );
    assert!(
        screen.contains("*3 modified · +128 -45"),
        "expected ⎇ Diff header diff stats:\n{screen}"
    );

    let wt_row_y = (0..26u16)
        .find(|&y| buffer_row(&terminal, y).contains("*3 +128 -45"))
        .expect("worktree row y");
    let wt_row = buffer_row(&terminal, wt_row_y);
    let wt_add_x = find_substr_col(&wt_row, "+128").expect("wt +128");
    let wt_del_x = find_substr_col(&wt_row, "-45").expect("wt -45");
    let buf2 = terminal.backend().buffer();
    assert_eq!(
        buf2[(wt_add_x, wt_row_y)].fg,
        app.ui_prefs.theme_palette.diff_add
    );
    assert_eq!(
        buf2[(wt_del_x, wt_row_y)].fg,
        app.ui_prefs.theme_palette.diff_del
    );

    let diff_hdr = buffer_row(&terminal, 0);
    let dh_add_x = find_substr_col(&diff_hdr, "+128").expect("diff header +128");
    let dh_del_x = find_substr_col(&diff_hdr, "-45").expect("diff header -45");
    assert_eq!(buf2[(dh_add_x, 0)].fg, app.ui_prefs.theme_palette.diff_add);
    assert_eq!(buf2[(dh_del_x, 0)].fg, app.ui_prefs.theme_palette.diff_del);
}

#[test]
fn join_landmark_live_and_hydrated_render_cards_while_join_note_stays_plain() {
    let mut app = App::new();
    seed_two_threads(&mut app);

    // /:commands uses JoinNote and must render as ↳ ..., never as a ━━ ᛇ Joined card
    app.thread_store
        .thread_blocks
        .entry("t-main".to_string())
        .or_default()
        .push_join_note("Agent commands:\n/review — Review changes");
    sync_thread_blocks_md(&mut app, "t-main");

    // Live ThreadMerged emits JoinLandmark on t-main using git_branch & diff_stats
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ThreadMerged {
            thread_id: "t-branch".to_string(),
            target_thread_id: "t-main".to_string(),
            summary: "Added JWT refresh token validation and unit coverage for expired signatures."
                .to_string(),
            source_title: Some("Auth Fix".to_string()),
            git_branch: Some("feat/auth-jwt".to_string()),
            diff_stats: Some((42, 7)),
        },
    );

    let mut terminal = Terminal::new(TestBackend::new(72, 24)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen = buffer_text(&terminal);
    assert!(screen.contains("↳ Agent commands:"), "{screen}");
    assert!(
        screen.contains("━━ ᛇ Joined feat/auth-jwt · +42/-7 ━━"),
        "expected JoinLandmark card header:\n{screen}"
    );
    assert!(
        screen.contains("  Added JWT refresh token validation"),
        "expected indented wrapped summary:\n{screen}"
    );

    // Verify colors on JoinLandmark header
    let hdr_y = (0..24u16)
        .find(|&y| buffer_row(&terminal, y).contains("━━ ᛇ Joined feat/auth-jwt"))
        .expect("join header row");
    let hdr_row = buffer_row(&terminal, hdr_y);
    let buf = terminal.backend().buffer();
    let rune_x = find_substr_col(&hdr_row, "ᛇ").expect("rune col");
    let add_x = find_substr_col(&hdr_row, "+42").expect("+42 col");
    let del_x = find_substr_col(&hdr_row, "-7").expect("-7 col");
    assert_eq!(buf[(rune_x, hdr_y)].fg, app.ui_prefs.theme_palette.accent);
    assert!(buf[(rune_x, hdr_y)].modifier.contains(Modifier::BOLD));
    assert_eq!(buf[(add_x, hdr_y)].fg, app.ui_prefs.theme_palette.diff_add);
    assert_eq!(buf[(del_x, hdr_y)].fg, app.ui_prefs.theme_palette.diff_del);

    // Clean diff_stats (None or (0,0)) omits · +N/-M
    let mut tr = ThreadTranscript::new();
    tr.push_join_landmark("clean-branch", Some((0, 0)), "No file changes");
    tr.push_join_note("Command list note");
    let lines = tr.render_lines_with_theme(80, &app.ui_prefs.theme_palette);
    let rendered: Vec<String> = lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert!(rendered.iter().any(|l| l == "━━ ᛇ Joined clean-branch ━━"));
    assert!(rendered.iter().any(|l| l == "↳ Command list note"));
    assert!(tr.full_plain_text().contains("━━ ᛇ Joined clean-branch ━━"));

    // Persisted DecisionLandmark system turns rehydrate into JoinLandmark across restarts/reconnects
    let landmark_with_stats = DecisionLandmark::new(
        ThreadId::now_v7(),
        "feat/rehydrate",
        "Merged schema updates",
    )
    .format_with_diff_stats(Some((19, 4)));
    let landmark_no_stats =
        DecisionLandmark::new(ThreadId::now_v7(), "docs-fix", "Updated docs").to_turn_content();
    let mut rehydrated = App::new();
    apply_hydrated_session(
        &mut rehydrated,
        &HydratedSession {
            active_thread_id: "t-main".to_string(),
            threads: vec![HydratedThread {
                id: "t-main".to_string(),
                title: "Main".to_string(),
                custom_name: None,
                agent_provider: None,
                turns: vec![
                    HydratedTurn {
                        id: "u1".to_string(),
                        role: "user".to_string(),
                        content: "Merge branch".to_string(),
                    },
                    HydratedTurn {
                        id: "s1".to_string(),
                        role: "system".to_string(),
                        content: landmark_with_stats,
                    },
                    HydratedTurn {
                        id: "s2".to_string(),
                        role: "system".to_string(),
                        content: landmark_no_stats,
                    },
                ],
                ..HydratedThread::default()
            }],
        },
    );
    let blocks = &rehydrated.thread_store.thread_blocks["t-main"].blocks;
    assert_eq!(
        blocks[1],
        TranscriptBlock::JoinLandmark {
            source: "feat/rehydrate".to_string(),
            diff_stats: Some((19, 4)),
            summary: "Merged schema updates".to_string(),
        }
    );
    assert_eq!(
        blocks[2],
        TranscriptBlock::JoinLandmark {
            source: "docs-fix".to_string(),
            diff_stats: None,
            summary: "Updated docs".to_string(),
        }
    );
    draw_frame_mut(&mut terminal, &mut rehydrated).unwrap();
    let rehydrated_screen = buffer_text(&terminal);
    assert!(
        rehydrated_screen.contains("━━ ᛇ Joined feat/rehydrate · +19/-4 ━━"),
        "{rehydrated_screen}"
    );
    assert!(
        rehydrated_screen.contains("━━ ᛇ Joined docs-fix ━━"),
        "{rehydrated_screen}"
    );
}

#[test]
fn turn_receipt_tracks_tools_ctx_delta_skips_empty_error_and_toggles_in_settings() {
    let mut app = App::new();
    app.thread_store.threads = vec![ThreadItem {
        id: "t-1".to_string(),
        title: "Main".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    }];
    app.thread_store.active_thread_id = "t-1".to_string();
    app.thread_store
        .thread_context_usage
        .insert("t-1".to_string(), ContextUsage::new(10_000, 200_000));

    // Submit prompt -> records baseline 10_000 tokens
    app.submit_composer_prompt("Inspect auth");
    // Force elapsed >= 4.2s
    app.thread_store
        .thread_turn_started_ms
        .insert("t-1".to_string(), now_epoch_ms().saturating_sub(4_200));

    // Duplicate ToolInvoked with same call_id must count only once
    for summary in ["src/lib.rs", "src/lib.rs (updated)"] {
        apply_engine_event(
            &mut app,
            TuiEngineEvent::ToolInvoked {
                thread_id: "t-1".to_string(),
                tool_name: "read_file".to_string(),
                tool_call_id: Some("call-1".to_string()),
                summary: Some(summary.to_string()),
                started_at_ms: Some(now_epoch_ms().saturating_sub(3_000)),
            },
        );
    }
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ToolResult {
            thread_id: "t-1".to_string(),
            tool_name: "read_file".to_string(),
            output: "ok".to_string(),
            tool_call_id: Some("call-1".to_string()),
            is_error: false,
            completed_at_ms: Some(now_epoch_ms().saturating_sub(2_000)),
        },
    );
    for cid in ["call-2", "call-3"] {
        apply_engine_event(
            &mut app,
            TuiEngineEvent::ToolInvoked {
                thread_id: "t-1".to_string(),
                tool_name: "grep".to_string(),
                tool_call_id: Some(cid.to_string()),
                summary: None,
                started_at_ms: None,
            },
        );
        apply_engine_event(
            &mut app,
            TuiEngineEvent::ToolResult {
                thread_id: "t-1".to_string(),
                tool_name: "grep".to_string(),
                output: "match".to_string(),
                tool_call_id: Some(cid.to_string()),
                is_error: false,
                completed_at_ms: None,
            },
        );
    }
    apply_engine_event(
        &mut app,
        TuiEngineEvent::StreamChunk {
            thread_id: "t-1".to_string(),
            content: "All checks look good.".to_string(),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ContextUsageUpdated {
            thread_id: "t-1".to_string(),
            usage: ContextUsage::new(22_400, 200_000),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t-1".to_string(),
            billed_tokens: None,
        },
    );

    let receipt = app.thread_store.thread_blocks["t-1"]
        .blocks
        .iter()
        .find(|b| matches!(b, TranscriptBlock::TurnReceipt { .. }))
        .expect("TurnReceipt block emitted");
    assert!(matches!(
        receipt,
        TranscriptBlock::TurnReceipt {
            elapsed_ms,
            tool_count: 3,
            ctx_delta_tokens: Some(12_400),
            billed_tokens: None,
        } if *elapsed_ms >= 4_200
    ));

    let mut terminal = Terminal::new(TestBackend::new(100, 26)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen_shown = buffer_text(&terminal);
    assert!(
        screen_shown.contains("3 tools · +12.4k ctx"),
        "expected TurnReceipt rendered:\n{screen_shown}"
    );
    // Receipt sits immediately below assistant reply with no blank separator line
    let reply_y = (0..26u16)
        .find(|&y| buffer_row(&terminal, y).contains("All checks look good."))
        .expect("reply row");
    let receipt_y = (0..26u16)
        .find(|&y| buffer_row(&terminal, y).contains("3 tools · +12.4k ctx"))
        .expect("receipt row");
    assert_eq!(receipt_y, reply_y + 1);
    let receipt_row = buffer_row(&terminal, receipt_y);
    let check_x = find_substr_col(&receipt_row, "✓").expect("check col");
    assert_eq!(
        terminal.backend().buffer()[(check_x, receipt_y)].fg,
        app.ui_prefs.theme_palette.muted
    );

    // Toggle "Turn completion receipt" in Settings -> invalidates cache and hides receipt live
    app.pending_actions.clear();
    let misses_before = app.render_cache.misses();
    app.open_theme_picker_on_tab(SettingsModalTab::Settings);
    app.handle_key_event(key(KeyCode::End));
    app.handle_key_event(key(KeyCode::Up)); // Tool approvals
    app.handle_key_event(key(KeyCode::Up)); // Turn completion receipt
    let modal_screen = {
        draw_frame_mut(&mut terminal, &mut app).unwrap();
        buffer_text(&terminal)
    };
    assert!(
        modal_screen.contains("[x] Turn completion receipt"),
        "{modal_screen}"
    );
    app.handle_key_event(key(KeyCode::Char(' ')));
    assert!(!app.ui_prefs.chrome_visibility.show_turn_receipts);
    assert!(matches!(
        app.pending_actions.pop_front(),
        Some(AppAction::SaveChromeVisibility { prefs }) if !prefs.show_turn_receipts
    ));
    app.handle_key_event(key(KeyCode::Esc));

    draw_frame_mut(&mut terminal, &mut app).unwrap();
    assert!(app.render_cache.misses() > misses_before);
    let screen_hidden = buffer_text(&terminal);
    assert!(
        !screen_hidden.contains("3 tools · +12.4k ctx"),
        "expected TurnReceipt hidden:\n{screen_hidden}"
    );

    // Empty turn (no assistant output, no tools) and error turn must NOT emit TurnReceipt
    let receipt_count_before = app.thread_store.thread_blocks["t-1"]
        .blocks
        .iter()
        .filter(|b| matches!(b, TranscriptBlock::TurnReceipt { .. }))
        .count();
    app.submit_composer_prompt("Empty turn");
    app.thread_store
        .thread_turn_started_ms
        .insert("t-1".to_string(), now_epoch_ms().saturating_sub(2_000));
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t-1".to_string(),
            billed_tokens: None,
        },
    );
    app.submit_composer_prompt("Errored turn");
    apply_engine_event(
        &mut app,
        TuiEngineEvent::Error {
            message: "boom".to_string(),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t-1".to_string(),
            billed_tokens: None,
        },
    );
    let receipt_count_after = app.thread_store.thread_blocks["t-1"]
        .blocks
        .iter()
        .filter(|b| matches!(b, TranscriptBlock::TurnReceipt { .. }))
        .count();
    assert_eq!(receipt_count_after, receipt_count_before);

    // Formatting edge cases: >= 60s, 1 tool, exact 12k, and billed tokens
    let mut fmt_tr = ThreadTranscript::new();
    fmt_tr.push_turn_receipt(65_000, 1, Some(12_000), Some(2_400_000));
    let fmt_lines = fmt_tr.render_lines(80);
    let fmt_txt: String = fmt_lines[0]
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    assert_eq!(fmt_txt, "✓ 1m 05s · 1 tool · +12k ctx · 2.4M billed");
}

#[test]
fn turn_billed_spend_does_not_overwrite_context_and_clear_removes_stale_context() {
    let mut app = App::new();
    app.thread_store.threads = vec![ThreadItem {
        id: "t-1".to_string(),
        title: "Main".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    }];
    app.thread_store.active_thread_id = "t-1".to_string();
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ContextUsageUpdated {
            thread_id: "t-1".to_string(),
            usage: ContextUsage::new(150_000, 1_000_000),
        },
    );
    app.submit_composer_prompt("Run deep analysis");
    apply_engine_event(
        &mut app,
        TuiEngineEvent::StreamChunk {
            thread_id: "t-1".to_string(),
            content: "Done.".to_string(),
        },
    );
    apply_engine_event(
        &mut app,
        TuiEngineEvent::TurnCompleted {
            thread_id: "t-1".to_string(),
            billed_tokens: Some(2_400_000),
        },
    );

    assert_eq!(
        app.thread_store.thread_context_usage.get("t-1").copied(),
        Some(ContextUsage::new(150_000, 1_000_000))
    );
    let receipt = app.thread_store.thread_blocks["t-1"]
        .blocks
        .iter()
        .find(|b| matches!(b, TranscriptBlock::TurnReceipt { .. }))
        .expect("TurnReceipt emitted");
    assert!(matches!(
        receipt,
        TranscriptBlock::TurnReceipt {
            billed_tokens: Some(2_400_000),
            ..
        }
    ));

    let mut terminal = Terminal::new(TestBackend::new(100, 26)).unwrap();
    draw_frame_mut(&mut terminal, &mut app).unwrap();
    let screen = buffer_text(&terminal);
    assert!(screen.contains("150k/1M"), "{screen}");
    assert!(screen.contains("2.4M billed"), "{screen}");

    // /clear emits ContextUsageUpdated(0, 0), removing stale context entry
    apply_engine_event(
        &mut app,
        TuiEngineEvent::ContextUsageUpdated {
            thread_id: "t-1".to_string(),
            usage: ContextUsage::new(0, 0),
        },
    );
    assert!(!app.thread_store.thread_context_usage.contains_key("t-1"));
}
