use super::chrome::*;
use super::*;
use crate::search::SearchDirection;
use ratatui::layout::Rect;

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
    app.interaction.transcript_search.open(SearchDirection::Forward);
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
