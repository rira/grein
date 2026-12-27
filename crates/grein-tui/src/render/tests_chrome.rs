use super::chrome::*;
use super::*;
use crate::app::{OverlayModal, SidebarView};
use crate::search::SearchDirection;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

#[test]
fn test_format_elapsed_ms_and_truncation_and_git_branch() {
    assert_eq!(format_elapsed_ms(0, 10_000), "0s");
    assert_eq!(format_elapsed_ms(5_000, 3_000), "0s");
    assert_eq!(format_elapsed_ms(1_000, 45_999), "44s");
    assert_eq!(format_elapsed_ms(1_000, 65_000), "1m 04s");
    assert_eq!(format_elapsed_ms(1_000, 3_665_000), "1h 01m");

    assert_eq!(truncate_single_line("  hello   world  ", 20), "hello world");
    assert_eq!(truncate_single_line("abcdefghij", 5), "abcd…");
    assert_eq!(truncate_single_line("abcdef", 1), "a");
    assert_eq!(truncate_single_line("abcdef", 0), "");

    assert_eq!(
        format_status_git_branch("worktree-abcdef123456"),
        "worktree: abcdef12"
    );
    assert_eq!(format_status_git_branch("feat-wt"), "worktree: feat");
    assert_eq!(format_status_git_branch("main"), "main");
}

#[test]
fn test_tail_single_line_short_long_and_utf8_boundaries() {
    assert_eq!(tail_single_line("", 24), "");
    assert_eq!(tail_single_line("   \n\t  ", 24), "");
    assert_eq!(tail_single_line("  hello\n\tworld  ", 24), "hello world");

    let multi = "First opening words\nsecond line of reasoning\nchecking final tail";
    let preview = tail_single_line(multi, 24);
    assert!(preview.starts_with('…'));
    assert!(preview.chars().count() <= 24);
    assert!(preview.ends_with("checking final tail"));
    assert_eq!(preview, "…ing checking final tail");

    let huge_prefix = format!("a{}", "🦀".repeat(300));
    let emoji_tail = tail_single_line(&huge_prefix, 24);
    assert_eq!(emoji_tail.chars().count(), 24);
    assert_eq!(emoji_tail, format!("…{}", "🦀".repeat(23)));

    let mixed_utf8 = "prefix text before emojis 🦀🔥✨🎉🚀";
    let mixed_tail = tail_single_line(mixed_utf8, 8);
    assert_eq!(mixed_tail, "…s 🦀🔥✨🎉🚀");
    assert_eq!(mixed_tail.chars().count(), 8);

    assert_eq!(tail_single_line("abcdef", 1), "f");
    assert_eq!(tail_single_line("abcdef", 0), "");
}

#[test]
fn test_text_display_metrics_unicode_width_and_truncation() {
    let metrics: &dyn TextDisplayMetrics = &UnicodeTextDisplayMetrics;
    assert_eq!(metrics.display_width("abc"), 3);
    assert_eq!(metrics.display_width("日本語"), 6);
    assert_eq!(metrics.display_width("a🦀b"), 4);

    let (prefix, used_w) = metrics.truncate_to_width("日本語abc", 5);
    assert_eq!(prefix, "日本");
    assert_eq!(used_w, 4);

    assert_eq!(metrics.truncate_with_ellipsis("日本語", 6), "日本語");
    assert_eq!(metrics.truncate_with_ellipsis("日本語", 5), "日本…");
    assert_eq!(metrics.truncate_with_ellipsis("🦀🦀", 2), "…");
    assert_eq!(metrics.truncate_with_ellipsis("🦀ab", 3), "🦀…");
    assert_eq!(metrics.truncate_with_ellipsis("🦀", 1), "");
    assert_eq!(metrics.truncate_with_ellipsis("abc", 0), "");
}

#[test]
fn test_active_selection_status_hint_presets_clearing_and_error_precedence() {
    use crate::keymap::KeymapPreset;
    use crate::selection::{PaneSelection, SelectionPane};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    let render_bar = |app: &AppState| -> String {
        let mut terminal = Terminal::new(TestBackend::new(120, 1)).unwrap();
        terminal
            .draw(|f| {
                render_status_bar_with_theme(
                    f,
                    Rect::new(0, 0, 120, 1),
                    app,
                    0,
                    &app.interaction.transcript_search,
                    &app.ui_prefs.theme_palette,
                );
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        (0..120u16)
            .map(|x| buf[(x, 0)].symbol())
            .collect::<String>()
    };

    let make_sel = || {
        Some(PaneSelection {
            pane: SelectionPane::Transcript,
            thread_id: Some("trunk".to_string()),
            anchor: (0, 0),
            focus: (0, 4),
            dragging: false,
            drag_moved: true,
            press_pos: None,
            cell_cols: None,
            selected_text: Some("hello".to_string()),
        })
    };

    let mut app = AppState::default();
    app.ui_prefs.keymap.preset = KeymapPreset::Standard;
    app.interaction.pane_selection = make_sel();
    let std_line = render_bar(&app);
    assert!(
        std_line.contains("Selection active · Ctrl+Shift+C / Right-click copy · Esc clear"),
        "{std_line}"
    );

    app.ui_prefs.keymap.preset = KeymapPreset::MacOs;
    let mac_line = render_bar(&app);
    assert!(
        mac_line.contains("Selection active · Cmd+C / Right-click copy · Esc clear"),
        "{mac_line}"
    );
    assert!(!mac_line.contains("Ctrl+Shift+C"), "{mac_line}");

    app.interaction.status_notice = Some("Error: copy failed".to_string());
    let err_line = render_bar(&app);
    assert!(err_line.contains("Error: copy failed"), "{err_line}");
    assert!(!err_line.contains("Selection active"), "{err_line}");

    app.interaction.status_notice = None;
    app.interaction
        .transcript_search
        .open(SearchDirection::Forward);
    let search_line = render_bar(&app);
    assert!(!search_line.contains("Selection active"), "{search_line}");

    app.interaction.transcript_search.clear();
    app.clear_pane_selection();
    let cleared_line = render_bar(&app);
    assert!(!cleared_line.contains("Selection active"), "{cleared_line}");
}

#[test]
fn cjk_and_emoji_widths_fit_slash_popup_session_picker_settings_and_sidebar_layout() {
    use crate::app::{App, OverlayModal, SlashPopupCandidate, ThreadItem, ThreadStore};
    use crate::engine_port::AgentSessionSummary;
    use crate::theme::{SettingsModalTab, ThemePickerModal, ThemePreset};
    use ratatui::backend::{Backend, TestBackend};
    use ratatui::Terminal;
    use unicode_width::UnicodeWidthStr;

    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);

    // 1. Slash popup row with CJK arg_hint & description must equal exact width 36
    let cand = SlashPopupCandidate {
        command: "/日本語".to_string(),
        arg_hint: "<参数>",
        description: "中文说明信息很长".to_string(),
    };
    let slash_line = super::slash_popup::format_slash_popup_row(&cand, true, 36, &theme);
    assert_eq!(
        slash_line.width(),
        36,
        "slash popup row width mismatch with CJK: {slash_line:?}"
    );

    // 2. Session picker row with CJK title & cwd must equal exact width 40
    let session = AgentSessionSummary {
        session_id: "sess12345678".to_string(),
        title: Some("日本語セッションタイトル".to_string()),
        cwd: Some("/work/项目目录".to_string()),
        updated_at: Some("2m".to_string()),
    };
    let sess_line = super::session_picker::format_session_row(&session, true, 40, &theme, None);
    assert_eq!(
        sess_line.width(),
        40,
        "session picker row width mismatch with CJK: {sess_line:?}"
    );

    // 3. Settings modal color input cursor must advance by display width for CJK input
    let mut app = App::default();
    let mut picker = ThemePickerModal::new(ThemePreset::TokyoNight, Default::default());
    picker.active_tab = SettingsModalTab::Colors;
    picker.color_input = Some("日本".to_string());
    app.interaction.settings_color_cursor = "日本".len();
    app.modals.active = Some(OverlayModal::Settings(picker));
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|f| {
            super::settings_modal::render_settings_modal(
                f,
                Rect::new(0, 0, 80, 24),
                app.modals.settings().unwrap(),
                &app,
                &theme,
            );
        })
        .unwrap();
    let pos = terminal
        .backend_mut()
        .get_cursor_position()
        .expect("expected color_input cursor");
    let buf = terminal.backend().buffer();
    let row_str: String = (0..80u16).map(|x| buf[(x, pos.y)].symbol()).collect();
    let x_start = (0..80u16)
        .find(|&x| buf[(x, pos.y)].symbol() == "日")
        .unwrap_or_else(|| panic!("color_input rendered: {row_str:?}"));
    assert_eq!(pos.x, x_start + "日本".width() as u16);

    // 4. Sidebar width computation accounts for CJK display width (2 cols/char)
    let cjk_app = App {
        thread_store: ThreadStore {
            active_thread_id: "t1".to_string(),
            threads: vec![ThreadItem {
                id: "t1".to_string(),
                title: "日本語の非常に長いスレッドタイトル".to_string(),
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    let ascii_app = App {
        thread_store: ThreadStore {
            active_thread_id: "t1".to_string(),
            threads: vec![ThreadItem {
                id: "t1".to_string(),
                title: "aaaaaaaaaaaaaaaaaa".to_string(), // 18 chars = 18 cols vs 18 CJK chars = 36 cols
                custom_name: None,
                anchors: Vec::new(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    let cjk_w = super::layout::compute_sidebar_width(&cjk_app, 140);
    let ascii_w = super::layout::compute_sidebar_width(&ascii_app, 140);
    assert!(
        cjk_w > ascii_w + 10,
        "CJK sidebar width ({cjk_w}) should be significantly wider than equal-char ASCII ({ascii_w})"
    );
}

#[test]
fn mid_buffer_cursors_render_at_cursor_offsets_for_help_settings_search_and_worktree_filter() {
    use crate::theme::{SettingsModalTab, ThemePickerModal, ThemePreset};
    use ratatui::backend::{Backend, TestBackend};
    use ratatui::Terminal;

    let theme = ThemePalette::default();

    // 1. Help modal filter renders block cursor at mid-buffer cursor offset
    let mut help_app = AppState::default();
    let mut help = crate::app::HelpModalState {
        filter_active: true,
        ..Default::default()
    };
    help.filter_input.buffer = "abc".to_string();
    help.filter_input.cursor = 1;
    help_app.modals.active = Some(OverlayModal::Help(help));
    let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    term.draw(|f| {
        super::help_modal::render_help_modal(f, Rect::new(0, 0, 100, 30), &help_app, &theme);
    })
    .unwrap();
    let buf = term.backend().buffer();
    let has_mid_cursor = (0..30u16).any(|y| {
        let row: String = (0..100u16).map(|x| buf[(x, y)].symbol()).collect();
        row.contains("Filter: a█bc")
    });
    assert!(
        has_mid_cursor,
        "expected mid-buffer 'Filter: a█bc' cursor in Help modal"
    );

    // 2. Settings color input places terminal cursor at settings_color_cursor
    let mut settings_app = AppState::default();
    let mut picker = ThemePickerModal::new(ThemePreset::TokyoNight, Default::default());
    picker.active_tab = SettingsModalTab::Colors;
    picker.color_input = Some("#112233".to_string());
    settings_app.interaction.settings_color_cursor = 2;
    settings_app.modals.active = Some(OverlayModal::Settings(picker));
    let mut s_term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    s_term
        .draw(|f| {
            super::settings_modal::render_settings_modal(
                f,
                Rect::new(0, 0, 80, 24),
                settings_app.modals.settings().unwrap(),
                &settings_app,
                &theme,
            );
        })
        .unwrap();
    let s_pos = s_term.backend_mut().get_cursor_position().unwrap();
    let s_buf = s_term.backend().buffer();
    let s_start = (0..80u16)
        .find(|&x| s_buf[(x, s_pos.y)].symbol() == "#")
        .unwrap();
    assert_eq!(s_pos.x, s_start + 2);

    // 3. Worktree filter places terminal cursor at worktree_filter_cursor
    let mut wt_app = AppState::default();
    wt_app.set_focus(crate::app::FocusedPane::Tree);
    wt_app.worktree_panel.sidebar_view = SidebarView::Worktrees;
    wt_app.worktree_panel.worktree_filter_active = true;
    wt_app.worktree_panel.worktree_filter_query = "main".to_string();
    wt_app.worktree_panel.worktree_filter_cursor = 1;
    let mut wt_term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    wt_term
        .draw(|f| {
            let result = super::sidebar_worktrees::render_worktrees_view(
                f,
                Rect::new(0, 0, 32, 20),
                &wt_app,
                true,
                None,
                &theme,
            );
            if let Some(pos) = result.cursor_pos {
                f.set_cursor_position(pos);
            }
        })
        .unwrap();
    let wt_pos = wt_term.backend_mut().get_cursor_position().unwrap();
    let wt_buf = wt_term.backend().buffer();
    let slash_x = (0..32u16)
        .find(|&x| wt_buf[(x, wt_pos.y)].symbol() == "/")
        .unwrap();
    assert_eq!(wt_pos.x, slash_x + 2);

    // 4. Transcript search places terminal cursor at transcript_search.cursor
    let mut search_app = AppState::default();
    search_app.interaction.transcript_search.editing = true;
    search_app.interaction.transcript_search.query = "findme".to_string();
    search_app.interaction.transcript_search.cursor = 2;
    let mut ch_term = Terminal::new(TestBackend::new(100, 30)).unwrap();
    ch_term
        .draw(|f| {
            if let Some(pos) = super::chrome::render_status_bar_with_theme(
                f,
                Rect::new(0, 0, 100, 1),
                &search_app,
                0,
                &search_app.interaction.transcript_search,
                &theme,
            ) {
                f.set_cursor_position(pos);
            }
        })
        .unwrap();
    let ch_pos = ch_term.backend_mut().get_cursor_position().unwrap();
    let ch_buf = ch_term.backend().buffer();
    let query_slash_x = (0..100u16)
        .find(|&x| {
            ch_buf[(x, 0)].symbol() == "/" && x + 1 < 100 && ch_buf[(x + 1, 0)].symbol() == "f"
        })
        .unwrap();
    assert_eq!(ch_pos.x, query_slash_x + 3);
}

#[test]
fn help_modal_popup_area_matches_rendered_narrow_popup_and_click_outside_dismisses() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    let find_rendered_popup_rect = |buf: &ratatui::buffer::Buffer| -> Rect {
        for y in 0..buf.area.height {
            let row_str: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
            if let Some(title_byte) = row_str.find("Keybindings & Commands") {
                let title_col = row_str[..title_byte].chars().count() as u16;
                let x0 = (0..=title_col)
                    .rfind(|&x| buf[(x, y)].symbol() == "╭")
                    .expect("expected ╭ on help modal title row");
                let x1 = ((title_col + 1)..buf.area.width)
                    .find(|&x| buf[(x, y)].symbol() == "╮")
                    .expect("expected ╮ on help modal title row");
                let y1 = ((y + 1)..buf.area.height)
                    .find(|&yy| buf[(x0, yy)].symbol() == "╰")
                    .expect("expected ╰ at help modal bottom-left");
                return Rect::new(x0, y, x1 - x0 + 1, y1 - y + 1);
            }
        }
        panic!("expected 'Keybindings & Commands' header in rendered buffer");
    };

    // Narrow width (< 68) triggers compact key_col_w and wrapping; filtered query gives < full height
    for (width, height, query) in [(48u16, 36u16, "split"), (54u16, 30u16, "")] {
        let mut app = AppState::default();
        let mut help = crate::app::HelpModalState::default();
        help.filter_input.buffer = query.to_string();
        help.filter_input.cursor = query.len();
        app.modals.active = Some(OverlayModal::Help(help));

        let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
        term.draw(|f| super::render_app_mut(f, &mut app)).unwrap();
        let rendered_rect = find_rendered_popup_rect(term.backend().buffer());
        let expected_rect = super::quick_switcher_modal::help_modal_popup_area(
            Rect::new(0, 0, width, height),
            &app,
        )
        .expect("help_modal_popup_area");
        assert_eq!(
            expected_rect, rendered_rect,
            "narrow width ({width}x{height}, query={query:?}) help_modal_popup_area mismatch"
        );

        if rendered_rect.y > 0 {
            // Click just inside top border keeps modal open
            app.handle_mouse_event(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: rendered_rect.x + 1,
                row: rendered_rect.y,
                modifiers: crossterm::event::KeyModifiers::NONE,
            });
            assert!(app.is_help_active());

            // Click just above top border dismisses modal
            app.handle_mouse_event(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: rendered_rect.x + 1,
                row: rendered_rect.y - 1,
                modifiers: crossterm::event::KeyModifiers::NONE,
            });
            assert!(
                !app.is_help_active(),
                "click outside narrow help modal above top border must dismiss"
            );
        } else if rendered_rect.x > 0 {
            app.handle_mouse_event(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: rendered_rect.x,
                row: rendered_rect.y + 1,
                modifiers: crossterm::event::KeyModifiers::NONE,
            });
            assert!(app.is_help_active());
            app.handle_mouse_event(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: rendered_rect.x - 1,
                row: rendered_rect.y + 1,
                modifiers: crossterm::event::KeyModifiers::NONE,
            });
            assert!(
                !app.is_help_active(),
                "click outside narrow help modal left of border must dismiss"
            );
        }
    }
}

#[test]
fn help_modal_copy_entry_notes_focused_ctrl_c_and_any_pane_ctrl_shift_c() {
    use crate::keymap::KeymapPreset;

    for preset in [KeymapPreset::Standard, KeymapPreset::MacOs] {
        let mut app = AppState::default();
        app.ui_prefs.keymap.preset = preset;
        let entries = super::help_modal::build_help_entries(&app);
        let copy_entry = entries
            .iter()
            .find(|e| e.keywords.contains("copy selection"))
            .expect("copy help entry");
        assert!(
            copy_entry.description.contains("Ctrl+Shift+C")
                && copy_entry.description.contains("any")
                && copy_entry.description.contains("Ctrl+C")
                && copy_entry.description.contains("focused"),
            "copy description for {preset:?} must distinguish Ctrl+Shift+C (any pane) vs Ctrl+C (focused): {:?}",
            copy_entry.description
        );
    }
}

#[test]
fn format_subagent_elapsed_freezes_on_terminal_and_strip_renders_running_only() {
    use crate::engine_port::{SubagentSnapshot, SubagentStatus};
    use crate::theme::ThemePalette;

    assert_eq!(
        format_subagent_elapsed(1_000, Some(9_000), SubagentStatus::Running, 20_000),
        Some("19s".to_string())
    );
    assert_eq!(
        format_subagent_elapsed(1_000, Some(9_000), SubagentStatus::Completed, 999_000),
        Some("8s".to_string())
    );
    assert_eq!(
        format_subagent_elapsed(1_000, Some(15_000), SubagentStatus::Failed, 999_000),
        Some("14s".to_string())
    );
    assert_eq!(
        format_subagent_elapsed(1_000, None, SubagentStatus::Completed, 999_000),
        None
    );

    let subagents = vec![
        SubagentSnapshot {
            id: "sa-done".to_string(),
            role: "FinishedWorker".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: Some("done".to_string()),
            status: SubagentStatus::Completed,
            started_at_ms: 100,
            completed_at_ms: Some(500),
        },
        SubagentSnapshot {
            id: "sa-fail".to_string(),
            role: "FailedWorker".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: Some("err".to_string()),
            status: SubagentStatus::Failed,
            started_at_ms: 100,
            completed_at_ms: Some(500),
        },
        SubagentSnapshot {
            id: "sa-run".to_string(),
            role: "ActiveWorker".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: Some("scanning".to_string()),
            status: SubagentStatus::Running,
            started_at_ms: 100,
            completed_at_ms: None,
        },
    ];
    let theme = ThemePalette::default();
    let mut term = Terminal::new(TestBackend::new(80, 5)).unwrap();
    term.draw(|f| {
        super::chrome::render_subagent_strip(f, Rect::new(0, 0, 80, 5), &subagents, &theme)
    })
    .unwrap();
    let buf = term.backend().buffer();
    let mut rendered = String::new();
    for y in 0..5 {
        for x in 0..80 {
            rendered.push_str(buf[(x, y)].symbol());
        }
        rendered.push('\n');
    }
    assert!(rendered.contains("ActiveWorker"), "{rendered}");
    assert!(!rendered.contains("FinishedWorker"), "{rendered}");
    assert!(!rendered.contains("FailedWorker"), "{rendered}");
}
