use super::*;
use crate::app::{
    AgentPickerModal, App, ConfigPickerModal, FocusedPane, PendingPermission,
    PendingProfileEnterConfirm, PendingQuitConfirm, PendingThreadDelete, PendingWorktreeDelete,
    ThreadItem,
};
use crate::theme::{ThemePickerModal, ThemePreset};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use std::collections::BTreeMap;

#[test]
fn test_composer_multiline_auto_grow_and_scroll() {
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut app = App::new();
    app.composer.input_buffer = "line1\nline2\nline3\nline4".to_string();

    terminal.draw(|f| render_app(f, &app)).unwrap();

    let buf = terminal.backend().buffer();
    let mut rendered = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            rendered.push_str(buf[(x, y)].symbol());
        }
        rendered.push('\n');
    }

    assert!(rendered.contains("line1"));
    assert!(rendered.contains("line2"));
    assert!(rendered.contains("line3"));
    assert!(rendered.contains("line4"));
}

#[test]
fn test_render_writes_max_scroll_renders_popup_and_tree_status() {
    let backend = TestBackend::new(110, 28);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut app = App::new();
    app.ui_prefs.chrome_visibility.show_subagents = true;
    app.thread_store.active_thread_id = "t-1".to_string();
    app.thread_store.threads = vec![
        ThreadItem {
            id: "t-1".to_string(),
            title: "Trunk".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "t-2".to_string(),
            title: "Side".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
    ];
    app.thread_store.thread_statuses
        .insert("t-1".to_string(), "streaming".to_string());
    app.thread_store.thread_statuses
        .insert("t-2".to_string(), "error".to_string());
    app.thread_store.active_transcript_md = (0..40)
        .map(|i| format!("Line {i}: long wrapped content for testing transcript scroll"))
        .collect::<Vec<_>>()
        .join("\n");
    app.sync_anchors();

    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let vp = app.transcript_viewport("t-1");
    assert!(vp.max_scroll() > 0);
    assert_eq!(vp.scroll_offset(), vp.max_scroll());

    let expected_before = vp.max_scroll();
    app.set_focus(FocusedPane::Transcript);
    app.handle_key_event(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Up,
        crossterm::event::KeyModifiers::NONE,
    ));
    assert_eq!(app.active_transcript_scroll_offset(), expected_before - 1);

    app.push_permission(PendingPermission::simple("r1", "Allow shell execution?"));
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();

    let buf = terminal.backend().buffer();
    let mut screen = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            screen.push_str(buf[(x, y)].symbol());
        }
        screen.push('\n');
    }
    assert!(screen.contains("Permission Required"));
    assert!(screen.contains("[y] Allow once · [a] Always · [t] Thread · [n] Deny"));
    assert!(!screen.contains("Blackboard"));
    assert!(screen.contains("●"));
    assert!(screen.contains("✗"));
    assert!(screen.contains("WRITE · AGENT"));
    assert!(screen.contains("Esc cancel · Ctrl+G manage"));
    assert!(!screen.contains("Enter: Send"));
}

#[test]
fn all_modals_render_without_panic_on_zero_sized_terminal() {
    type ModalCase = (&'static str, fn(&mut App));
    let cases: [ModalCase; 12] = [
        ("pending_permission", |app| {
            app.push_permission(PendingPermission::simple(
                "req-1",
                "Allow tool execution?",
            ));
        }),
        ("show_help_modal", |app| {
            app.modals.active = Some(crate::app::OverlayModal::Help(Default::default()));
        }),
        ("theme_picker", |app| {
            app.modals.active = Some(crate::app::OverlayModal::Settings(ThemePickerModal::new(
                ThemePreset::default(),
                BTreeMap::new(),
            )));
        }),
        ("agent_picker", |app| {
            app.modals.active = Some(crate::app::OverlayModal::AgentPicker(AgentPickerModal {
                selected_idx: 0,
                target_thread_id: "t-1".to_string(),
            }));
        }),
        ("config_picker", |app| {
            app.modals.active = Some(crate::app::OverlayModal::ConfigPicker(ConfigPickerModal {
                thread_id: "t-1".to_string(),
                config_id: "model".to_string(),
                title: "Model".to_string(),
                current_value: "default".to_string(),
                options: Vec::new(),
                selected_index: 0,
                set_default: false,
            }));
        }),
        ("pending_worktree_delete", |app| {
            app.modals.set_worktree_delete(PendingWorktreeDelete {
                path: "/tmp/wt".to_string(),
                label: "wt-1".to_string(),
                dirty_count: 1,
                attached_count: 1,
                force: false,
            });
        }),
        ("pending_thread_delete", |app| {
            app.modals.set_thread_delete(PendingThreadDelete {
                thread_id: "t-1".to_string(),
                title: "Thread".to_string(),
            });
        }),
        ("pending_quit_confirm", |app| {
            app.modals.set_quit_confirm(PendingQuitConfirm {
                active_terminals: 1,
                busy_agents: 1,
            });
        }),
        ("palette_active", |app| {
            app.open_command_palette("th");
        }),
        ("profile_picker", |app| {
            app.open_profile_picker(None);
        }),
        ("pending_profile_enter", |app| {
            app.modals.set_profile_enter(PendingProfileEnterConfirm {
                target_thread_id: "t-2".to_string(),
                target_profile: "prod-rw".to_string(),
                badge: "PROD-RW".to_string(),
                badge_tone: Some("error".to_string()),
                enter_write: true,
            });
        }),
        ("race_launch", |app| {
            app.modals.active = Some(crate::app::OverlayModal::RaceLaunch(
                crate::app::RaceLaunchModalState {
                    parent_thread_id: "t-1".to_string(),
                    parent_title: "Main".to_string(),
                    slots: vec![
                        crate::app::RaceSlotDraft {
                            provider_id: "claude".to_string(),
                            model_override: None,
                            effort_override: None,
                        },
                        crate::app::RaceSlotDraft {
                            provider_id: "agy".to_string(),
                            model_override: Some("sonnet".to_string()),
                            effort_override: Some("high".to_string()),
                        },
                    ],
                    prompt: "Benchmark both".to_string(),
                    cursor: 14,
                    focus_row: 2,
                },
            ));
        }),
    ];

    for (name, setup) in cases {
        for (w, h) in [(80, 0), (0, 24), (0, 0)] {
            let mut app = App::new();
            setup(&mut app);
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                terminal.draw(|f| render_app(f, &app)).unwrap();
            }));
            assert!(
                result.is_ok(),
                "modal '{name}' panicked on ({w}, {h}) terminal"
            );
        }
    }
}

#[test]
fn composer_cursor_is_not_placed_out_of_bounds_on_tiny_rects() {
    for (w, h) in [(2, 10), (1, 10), (80, 2), (80, 3)] {
        let mut app = App::new();
        app.set_focus(FocusedPane::Composer);
        app.composer.input_buffer = "hello world".to_string();
        app.composer.cursor_position = app.composer.input_buffer.len();

        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();

        assert!(
            app.interaction.pane_rects.composer_inner.is_none(),
            "expected no composer_inner on ({w}, {h}), got {:?}",
            app.interaction.pane_rects.composer_inner
        );
        let pos = terminal.get_cursor_position().unwrap();
        assert!(
            pos.x < w && pos.y < h && pos == ratatui::layout::Position::new(0, 0),
            "cursor should not be placed on border or out of bounds for ({w}, {h}), got {pos:?}"
        );
    }

    let mut app = App::new();
    app.set_focus(FocusedPane::Composer);
    app.composer.input_buffer = "hello".to_string();
    app.composer.cursor_position = 5;
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();
    let inner = app
        .interaction.pane_rects
        .composer_inner
        .expect("80x24 should have composer_inner");
    let pos = terminal.get_cursor_position().unwrap();
    assert!(
        inner.contains(pos),
        "cursor {pos:?} must stay strictly within composer_inner {inner:?}"
    );
}

#[test]
fn terminal_pane_hides_cursor_in_scrollback() {
    use crate::engine_port::{PtyScreenSnapshot, ThreadMeta};
    use grein_core::ThreadKind;
    use ratatui::layout::Position;

    let setup_terminal_app = |scrollback_offset: usize| {
        let mut app = App::new();
        app.thread_store.active_thread_id = "term-1".to_string();
        app.thread_store.threads = vec![ThreadItem {
            id: "term-1".to_string(),
            title: "Shell".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        }];
        app.thread_store.thread_meta.insert(
            "term-1".to_string(),
            ThreadMeta {
                thread_id: "term-1".to_string(),
                kind: ThreadKind::Terminal,
                ..Default::default()
            },
        );
        app.thread_store.pty_screens.insert(
            "term-1".to_string(),
            PtyScreenSnapshot {
                rows: 20,
                cols: 60,
                cursor_row: 4,
                cursor_col: 7,
                scrollback_offset,
                ..Default::default()
            },
        );
        app.set_focus(FocusedPane::Terminal);
        app
    };

    let mut live_app = setup_terminal_app(0);
    let mut live_terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    live_terminal
        .draw(|f| render_app_mut(f, &mut live_app))
        .unwrap();
    let inner = live_app
        .interaction
        .pane_rects
        .right_inner
        .expect("terminal inner rect should exist");
    let live_pos = live_terminal.get_cursor_position().unwrap();
    assert_eq!(live_pos, Position::new(inner.x + 7, inner.y + 4));

    let mut scroll_app = setup_terminal_app(3);
    let mut scroll_terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    scroll_terminal
        .draw(|f| render_app_mut(f, &mut scroll_app))
        .unwrap();
    let scroll_pos = scroll_terminal.get_cursor_position().unwrap();
    assert_eq!(
        scroll_pos,
        Position::new(0, 0),
        "cursor should not be placed when viewing scrollback, got {scroll_pos:?}"
    );
}

#[test]
fn composer_footer_shows_latest_tail_of_thinking_preview() {
    let mut app = App::new();
    app.ui_prefs.chrome_visibility.show_subagents = true;
    app.thread_store.active_thread_id = "t-1".to_string();
    app.thread_store.threads = vec![ThreadItem {
        id: "t-1".to_string(),
        title: "Main".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    }];
    app.thread_store.thread_statuses
        .insert("t-1".to_string(), "thinking".to_string());
    app.thread_store.thread_thoughts.insert(
        "t-1".to_string(),
        "First opening thought words\nsecond line\nfinal tail update".to_string(),
    );

    let mut terminal = Terminal::new(TestBackend::new(140, 24)).unwrap();
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();

    let composer_inner = app
        .interaction.pane_rects
        .composer_inner
        .expect("composer_inner should exist");
    let footer_row = composer_inner.y + composer_inner.height;
    let buf = terminal.backend().buffer();
    let mut footer_line = String::new();
    for x in 0..buf.area.width {
        footer_line.push_str(buf[(x, footer_row)].symbol());
    }
    assert!(
        footer_line.contains("…") && footer_line.contains("final tail update"),
        "expected tail thinking preview on Composer bottom border, got: {footer_line}"
    );
    assert!(
        !footer_line.contains("First opening"),
        "expected opening thought words to be scrolled out, got: {footer_line}"
    );

    let status_row = buf.area.height - 1;
    let status_line: String = (0..buf.area.width).map(|x| buf[(x, status_row)].symbol()).collect();
    assert!(status_line.contains("0 subagents"), "{status_line}");
    assert!(!status_line.contains("final tail update"), "{status_line}");
}

#[test]
fn status_bar_shows_disconnected_warning_badge() {
    let mut app = App::new();
    app.daemon_disconnected = Some("eof".to_string());
    let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();

    let buf = terminal.backend().buffer();
    let status_row = buf.area.height - 1;
    let mut status_line = String::new();
    for x in 0..buf.area.width {
        status_line.push_str(buf[(x, status_row)].symbol());
    }
    let lower = status_line.to_ascii_lowercase();
    assert!(
        lower.contains("disconnected") || lower.contains("reconnecting"),
        "expected disconnected/reconnecting badge in status bar, got: {status_line}"
    );
}

#[test]
fn depth0_sidebar_renders_workspace_identity_for_roots() {
    use crate::engine_port::ThreadMeta;
    use grein_core::ThreadKind;

    let mut app = App::new();
    app.thread_store.active_thread_id = "r1".to_string();
    app.thread_store.threads = vec![
        ThreadItem {
            id: "r1".to_string(),
            title: "Main".to_string(),
            custom_name: None,
            anchors: Vec::new(),
        },
        ThreadItem {
            id: "r2".to_string(),
            title: "Auth Bug".to_string(),
            custom_name: Some("Auth".to_string()),
            anchors: Vec::new(),
        },
    ];
    app.thread_store.thread_meta.insert(
        "r1".to_string(),
        ThreadMeta {
            thread_id: "r1".to_string(),
            parent_thread_id: None,
            kind: ThreadKind::Agent,
            cwd: Some("/tmp/grein".to_string()),
            git_remote: Some("org/repo".to_string()),
            ..Default::default()
        },
    );
    app.thread_store.thread_meta.insert(
        "r2".to_string(),
        ThreadMeta {
            thread_id: "r2".to_string(),
            parent_thread_id: None,
            kind: ThreadKind::Agent,
            cwd: Some("/tmp/api".to_string()),
            git_remote: Some("org/api".to_string()),
            ..Default::default()
        },
    );
    app.sync_anchors();

    let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();

    let buf = terminal.backend().buffer();
    let mut screen = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            screen.push_str(buf[(x, y)].symbol());
        }
        screen.push('\n');
    }
    assert!(screen.contains("1 ᛉ org/repo"), "expected workspace primary label in:\n{screen}");
    assert!(
        screen.contains("2 ᛉ [Auth]") && screen.contains("org/api"),
        "expected custom name + workspace suffix in:\n{screen}"
    );
}

#[test]
fn agent_pane_title_prefers_workspace_root_over_cwd_when_remote_absent() {
    use crate::engine_port::ThreadMeta;
    use grein_core::ThreadKind;

    let mut app = App::new();
    app.thread_store.active_thread_id = "r1".to_string();
    app.thread_store.threads = vec![ThreadItem {
        id: "r1".to_string(),
        title: "Main".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    }];
    app.thread_store.thread_meta.insert(
        "r1".to_string(),
        ThreadMeta {
            thread_id: "r1".to_string(),
            parent_thread_id: None,
            kind: ThreadKind::Agent,
            cwd: Some("/tmp/worktree-feat".to_string()),
            workspace_root: Some("/tmp/root-repo".to_string()),
            ..Default::default()
        },
    );
    app.sync_anchors();

    let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
    terminal.draw(|f| render_app_mut(f, &mut app)).unwrap();

    let buf = terminal.backend().buffer();
    let mut top_row = String::new();
    for x in 0..buf.area.width {
        top_row.push_str(buf[(x, 0)].symbol());
    }
    assert!(
        top_row.contains("✦ /tmp/root-repo"),
        "expected workspace_root in pane title, got: {top_row}"
    );
    assert!(
        !top_row.contains("/tmp/worktree-feat"),
        "did not expect worktree cwd in pane title, got: {top_row}"
    );
}

#[test]
fn plan_strip_anchored_connector_and_step_contrast() {
    use crate::engine_port::{PlanEntry, PlanEntryStatus};
    use ratatui::layout::Rect;
    use ratatui::style::Modifier;

    let mut app = App::new();
    app.ui_prefs.chrome_visibility.show_subagents = true;
    app.thread_store.active_thread_id = "t-1".to_string();
    app.thread_store.thread_plans.insert(
        "t-1".to_string(),
        vec![
            PlanEntry {
                content: "Step done".to_string(),
                status: PlanEntryStatus::Completed,
                priority: None,
            },
            PlanEntry {
                content: "Step active".to_string(),
                status: PlanEntryStatus::InProgress,
                priority: None,
            },
            PlanEntry {
                content: "Step pending".to_string(),
                status: PlanEntryStatus::Pending,
                priority: None,
            },
            PlanEntry {
                content: "Step failed".to_string(),
                status: PlanEntryStatus::Failed,
                priority: None,
            },
            PlanEntry {
                content: "Step skipped".to_string(),
                status: PlanEntryStatus::Skipped,
                priority: None,
            },
        ],
    );

    let area = Rect::new(0, 0, 80, 6);
    assert_eq!(plan_strip_height(&app, false), 6);

    let mut terminal = Terminal::new(TestBackend::new(80, 6)).unwrap();
    terminal
        .draw(|f| render_plan_strip(f, area, &app))
        .unwrap();

    let buf = terminal.backend().buffer();
    let row_text = |y: u16| -> String {
        (0..80)
            .map(|x| buf[(x, y)].symbol())
            .collect::<String>()
            .trim_end()
            .to_string()
    };

    assert!(row_text(1).starts_with("  └ ✓ Step done"), "got: {:?}", row_text(1));
    assert!(row_text(2).starts_with("    ● Step active"), "got: {:?}", row_text(2));
    assert!(row_text(3).starts_with("    ○ Step pending"), "got: {:?}", row_text(3));
    assert!(row_text(4).starts_with("    ✗ Step failed"), "got: {:?}", row_text(4));
    assert!(row_text(5).starts_with("    – Step skipped"), "got: {:?}", row_text(5));

    let theme = &app.ui_prefs.theme_palette;
    // x=0 is 1-col left margin; prefix starts at x=1: " └ " (x=1..4), glyph at x=4, text at x=6
    assert_eq!(buf[(2, 1)].symbol(), "└");
    assert_eq!(buf[(2, 1)].fg, theme.muted);
    assert_eq!(buf[(4, 1)].symbol(), "✓");
    assert_eq!(buf[(4, 1)].fg, theme.success);
    assert_eq!(buf[(6, 1)].fg, theme.muted);

    assert_eq!(buf[(4, 2)].symbol(), "●");
    assert_eq!(buf[(4, 2)].fg, theme.accent);
    assert!(buf[(4, 2)].modifier.contains(Modifier::BOLD));
    assert_eq!(buf[(6, 2)].fg, theme.accent);
    assert!(buf[(6, 2)].modifier.contains(Modifier::BOLD));

    assert_eq!(buf[(4, 3)].symbol(), "○");
    assert_eq!(buf[(4, 3)].fg, theme.muted);
    assert_eq!(buf[(6, 3)].fg, theme.text);

    assert_eq!(buf[(4, 4)].symbol(), "✗");
    assert_eq!(buf[(4, 4)].fg, theme.error);
    assert_eq!(buf[(6, 4)].fg, theme.error);

    assert_eq!(buf[(4, 5)].symbol(), "–");
    assert_eq!(buf[(4, 5)].fg, theme.muted);
    assert_eq!(buf[(6, 5)].fg, theme.muted);

    // Row 0 gets " └ " even when status is Pending
    app.thread_store.thread_plans.insert(
        "t-1".to_string(),
        vec![PlanEntry {
            content: "First pending".to_string(),
            status: PlanEntryStatus::Pending,
            priority: None,
        }],
    );
    let mut terminal2 = Terminal::new(TestBackend::new(80, 2)).unwrap();
    terminal2
        .draw(|f| render_plan_strip(f, Rect::new(0, 0, 80, 2), &app))
        .unwrap();
    let buf2 = terminal2.backend().buffer();
    let r1: String = (0..80).map(|x| buf2[(x, 1)].symbol()).collect();
    assert!(r1.starts_with("  └ ○ First pending"), "got: {r1:?}");
}

#[test]
fn plan_strip_live_thought_only_and_summary_override_with_ctrl_o_hint() {
    use crate::engine_port::{PlanEntry, PlanEntryStatus};
    use crate::status::now_epoch_ms;
    use ratatui::layout::Rect;
    use ratatui::style::Modifier;

    let mut app = App::new();
    app.ui_prefs.chrome_visibility.show_subagents = true;
    app.thread_store.active_thread_id = "t-1".to_string();
    app.thread_store.thread_thoughts.insert(
        "t-1".to_string(),
        "Earlier finished paragraph\n\nSubagent parallelization in Wave 2".to_string(),
    );
    app.thread_store.thread_turn_started_ms
        .insert("t-1".to_string(), now_epoch_ms().saturating_sub(6_000));

    // Thought-only strip has height 1
    assert_eq!(plan_strip_height(&app, false), 1);
    assert_eq!(plan_strip_height(&app, true), 0);

    let mut terminal = Terminal::new(TestBackend::new(80, 1)).unwrap();
    terminal
        .draw(|f| render_plan_strip(f, Rect::new(0, 0, 80, 1), &app))
        .unwrap();
    let buf = terminal.backend().buffer();
    let line: String = (0..80).map(|x| buf[(x, 0)].symbol()).collect();
    assert!(
        line.contains("Subagent parallelization in Wave 2"),
        "expected latest thought line, got: {line:?}"
    );
    assert!(
        !line.contains("Earlier finished paragraph"),
        "did not expect earlier paragraph, got: {line:?}"
    );
    assert!(line.contains("6s") || line.contains("7s"), "expected elapsed, got: {line:?}");

    let theme = &app.ui_prefs.theme_palette;
    let has_accent_bold = (0..80)
        .any(|x| buf[(x, 0)].fg == theme.accent && buf[(x, 0)].modifier.contains(Modifier::BOLD));
    assert!(has_accent_bold, "expected shimmer accent+bold cells in thought header");

    // Non-empty plan overrides summary with active thought, hides (ctrl+o) when expanded
    app.thread_store.thread_plans.insert(
        "t-1".to_string(),
        vec![
            PlanEntry {
                content: "Step 1".to_string(),
                status: PlanEntryStatus::Completed,
                priority: None,
            },
            PlanEntry {
                content: "Step 2".to_string(),
                status: PlanEntryStatus::InProgress,
                priority: None,
            },
        ],
    );
    let mut terminal2 = Terminal::new(TestBackend::new(100, 3)).unwrap();
    terminal2
        .draw(|f| render_plan_strip(f, Rect::new(0, 0, 100, 3), &app))
        .unwrap();
    let buf2 = terminal2.backend().buffer();
    let summary_expanded: String = (0..100).map(|x| buf2[(x, 0)].symbol()).collect();
    assert!(
        summary_expanded.contains("1/2 steps · Subagent parallelization in Wave 2"),
        "got: {summary_expanded:?}"
    );
    assert!(
        !summary_expanded.contains("(ctrl+o)"),
        "expanded summary must omit (ctrl+o), got: {summary_expanded:?}"
    );

    // Collapsed summary shows (ctrl+o)
    app.thread_store.thread_plan_collapsed.insert("t-1".to_string(), true);
    let mut terminal3 = Terminal::new(TestBackend::new(100, 1)).unwrap();
    terminal3
        .draw(|f| render_plan_strip(f, Rect::new(0, 0, 100, 1), &app))
        .unwrap();
    let buf3 = terminal3.backend().buffer();
    let summary_collapsed: String = (0..100).map(|x| buf3[(x, 0)].symbol()).collect();
    assert!(
        summary_collapsed.contains("(ctrl+o)"),
        "collapsed summary must include (ctrl+o), got: {summary_collapsed:?}"
    );

    // Finished/idle plan renders plain muted without shimmer
    app.thread_store.thread_thoughts.remove("t-1");
    app.thread_store.thread_plans.insert(
        "t-1".to_string(),
        vec![PlanEntry {
            content: "Step 1".to_string(),
            status: PlanEntryStatus::Completed,
            priority: None,
        }],
    );
    let mut terminal4 = Terminal::new(TestBackend::new(80, 1)).unwrap();
    terminal4
        .draw(|f| render_plan_strip(f, Rect::new(0, 0, 80, 1), &app))
        .unwrap();
    let buf4 = terminal4.backend().buffer();
    let done_line: String = (0..80).map(|x| buf4[(x, 0)].symbol()).collect();
    assert!(done_line.contains("✓ 1/1 steps · done"), "got: {done_line:?}");
    let any_accent = (0..80).any(|x| buf4[(x, 0)].fg == theme.accent);
    assert!(!any_accent, "finished summary must not shimmer with accent");
}

#[test]
fn worktree_diff_pane_disables_list_hanging_indent_and_spacing() {
    let mut app = App::default();
    app.set_focus(crate::app::FocusedPane::Tree);
    app.worktree_panel.sidebar_view = crate::app::SidebarView::Worktrees;
    app.worktree_panel.worktrees = vec![crate::engine_port::WorktreeEntry {
        repo_name: "grein".to_string(),
        repo_root: "/tmp/grein".to_string(),
        path: "/tmp/grein-wt".to_string(),
        branch: Some("feat/test".to_string()),
        head_short: None,
        is_primary: false,
        is_detached: false,
        is_grein_managed: true,
        dirty_count: 1,
        added_lines: 0,
        deleted_lines: 0,
        attached_thread_ids: Vec::new(),
    }];
    app.worktree_panel.worktree_selected_idx = 1;
    app.clamp_worktree_selection();
    app.worktree_panel.worktree_diff_path = Some("/tmp/grein-wt".to_string());
    app.worktree_panel.worktree_diff_preview =
        " 1. context numbered line wraps across width\n 2. second numbered line wraps across width"
            .to_string();

    let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
    terminal.draw(|f| super::render_mut(f, &mut app)).unwrap();

    assert!(
        !app.interaction.last_rendered_lines.is_empty(),
        "expected worktree diff lines to be captured"
    );
    assert!(
        app.interaction.last_rendered_meta
            .iter()
            .all(|m| m.hanging_indent_cols == 0),
        "worktree diff lines must never trigger hanging indent: {:?}",
        app.interaction.last_rendered_meta
    );
    let plain: Vec<String> = app
        .interaction.last_rendered_lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    let first_idx = plain
        .iter()
        .position(|l| l.contains("1. context"))
        .expect("diff line 1");
    let second_idx = plain
        .iter()
        .position(|l| l.contains("2. second"))
        .expect("diff line 2");
    assert!(
        !plain[first_idx..second_idx].iter().any(|l| l.is_empty()),
        "worktree diff must not insert Option 1 blank lines: {plain:?}"
    );
}

#[test]
fn cross_thread_search_highlight_cache_keys_on_thread_and_matches_fp() {
    use crate::app::{TranscriptCacheKey, TranscriptRenderCache};
    use crate::search::{SearchDirection, SearchMatch};

    let mut cache = TranscriptRenderCache::default();
    let key_a = TranscriptCacheKey {
        thread_id: "a1".to_string(),
        inner_width: 60,
        truecolor: true,
        theme_fp: 1,
        content_fp: 10,
        content_len: 10,
        use_blocks: false,
        blocks_count: 0,
        show_turn_receipts: true,
        running_tool_elapsed_sec: None,
    };
    let key_b = TranscriptCacheKey {
        thread_id: "a2".to_string(),
        content_fp: 20,
        ..key_a.clone()
    };
    let matches_a = vec![
        SearchMatch { line_index: 0, byte_start: 0, byte_end: 6 },
        SearchMatch { line_index: 2, byte_start: 0, byte_end: 6 },
    ];
    let matches_b = vec![
        SearchMatch { line_index: 4, byte_start: 0, byte_end: 6 },
        SearchMatch { line_index: 7, byte_start: 0, byte_end: 6 },
    ];
    let fp_a = crate::app::search_matches_fingerprint(&matches_a);
    let fp_b = crate::app::search_matches_fingerprint(&matches_b);
    assert_ne!(fp_a, fp_b);

    cache.record_search_computed(key_a.clone(), "needle".to_string(), SearchDirection::Forward, fp_a);
    assert!(cache.has_fresh_search(&key_a, "needle", SearchDirection::Forward, fp_a));

    // Searching in thread a2 with same matches.len() (2) must invalidate a1's freshness
    cache.record_search_computed(key_b.clone(), "needle".to_string(), SearchDirection::Forward, fp_b);
    assert!(
        !cache.has_fresh_search(&key_a, "needle", SearchDirection::Forward, fp_b),
        "must not treat a1 cache as fresh when shared transcript_search holds a2's matches"
    );
    assert!(
        !cache.has_fresh_search(&key_a, "needle", SearchDirection::Forward, fp_a),
        "must not treat a1 cache as fresh when last computed search was for thread a2"
    );
}

#[test]
fn transcript_and_diff_scroll_exceed_u16_max_without_wrapping() {
    use crate::app::{App, FocusedPane, SidebarView, ThreadItem, ThreadStore};
    use crate::engine_port::WorktreeEntry;

    let mut app = App {
        thread_store: ThreadStore {
            active_thread_id: "a1".to_string(),
            threads: vec![ThreadItem {
                id: "a1".to_string(),
                title: "Big".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    let total_lines = (u16::MAX as usize) + 50;
    app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    app.worktree_panel.worktrees = vec![WorktreeEntry {
        repo_root: "/repo".to_string(),
        repo_name: "repo".to_string(),
        path: "/repo".to_string(),
        branch: Some("main".to_string()),
        attached_thread_ids: vec!["a1".to_string()],
        dirty_count: 1,
        added_lines: 1,
        deleted_lines: 0,
        is_primary: true,
        ..WorktreeEntry::default()
    }];
    app.worktree_panel.worktree_selected_idx = 1;
    app.clamp_worktree_selection();
    app.worktree_panel.worktree_diff_path = Some("/repo".to_string());
    app.worktree_panel.worktree_diff_preview = "a\n".repeat(total_lines);
    app.worktree_panel.worktree_diff_scroll = (u16::MAX as usize) + 20;
    app.interaction.focused_pane = FocusedPane::Tree;

    let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
    let mut out = None;
    terminal
        .draw(|f| {
            out = Some(super::render_frame_with_color_support(
                f,
                &app,
                true,
                false,
                None,
            ));
        })
        .unwrap();
    let frame_out = out.unwrap();
    assert!(
        frame_out.worktree_diff_max_scroll > u16::MAX as usize,
        "expected diff max_scroll > u16::MAX, got {}",
        frame_out.worktree_diff_max_scroll
    );
    assert_eq!(frame_out.worktree_diff_scroll, (u16::MAX as usize) + 20);
}

#[test]
fn status_bar_search_cursor_aligns_with_rendered_query_across_pills_and_reconnect_badge() {
    use crate::app::{App, FocusedPane, ThreadItem, ThreadStore};
    use crate::engine_port::ThreadMeta;
    use grein_core::ThreadKind;
    use ratatui::layout::Position;

    fn render_and_check(app: &App, label: &str) {
    let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
    let mut out = None;
    terminal
        .draw(|f| {
            out = Some(super::render_frame_with_color_support(
                f, app, true, false, None,
            ));
        })
        .unwrap();
    let frame_out = out.unwrap();
    let pos = frame_out
        .cursor_pos
        .unwrap_or_else(|| panic!("{label}: expected cursor_pos"));
    let status_y = 19u16;
    let buf = terminal.backend().buffer();
    let row_str: String = (0..100)
        .map(|x| buf[(x, status_y)].symbol())
        .collect();
    let byte_idx = row_str
        .find("/abc")
        .unwrap_or_else(|| panic!("{label}: '/abc' not found in status bar: {row_str:?}"));
    let col_before = unicode_width::UnicodeWidthStr::width(&row_str[..byte_idx]) as u16;
        let expected_x = col_before + 4;
        assert_eq!(
            pos,
            Position::new(expected_x, status_y),
            "{label}: cursor drifted vs rendered '/abc' in status bar: {row_str:?}"
        );
    }

    let mut group_app = App {
        thread_store: ThreadStore {
            active_thread_id: "g1".to_string(),
            threads: vec![ThreadItem {
                id: "g1".to_string(),
                title: "Group".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    group_app.thread_store.thread_meta.insert(
        "g1".to_string(),
        ThreadMeta {
            thread_id: "g1".to_string(),
            kind: ThreadKind::Group,
            ..ThreadMeta::default()
        },
    );
    group_app.interaction.focused_pane = FocusedPane::Tree;
    group_app.interaction.transcript_search.editing = true;
    group_app.interaction.transcript_search.query = "abc".to_string();
    group_app.interaction.transcript_search.cursor = 3;
    render_and_check(&group_app, "MANAGE GROUP pill");

    let mut shell_app = App {
        thread_store: ThreadStore {
            active_thread_id: "s1".to_string(),
            threads: vec![ThreadItem {
                id: "s1".to_string(),
                title: "Shell".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    shell_app.thread_store.thread_meta.insert(
        "s1".to_string(),
        ThreadMeta {
            thread_id: "s1".to_string(),
            kind: ThreadKind::Terminal,
            ..ThreadMeta::default()
        },
    );
    shell_app.interaction.focused_pane = FocusedPane::Transcript;
    shell_app.interaction.transcript_search.editing = true;
    shell_app.interaction.transcript_search.query = "abc".to_string();
    shell_app.interaction.transcript_search.cursor = 3;
    shell_app.daemon_disconnected = Some("down".to_string());
    render_and_check(&shell_app, "WRITE SHELL + disconnected badge");
}
