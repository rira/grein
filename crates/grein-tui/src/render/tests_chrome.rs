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
        std_line.contains("Selection active · Ctrl+Shift+C / Ctrl+C copy · Esc clear"),
        "{std_line}"
    );

    app.ui_prefs.keymap.preset = KeymapPreset::MacOs;
    let mac_line = render_bar(&app);
    assert!(
        mac_line.contains("Selection active · Ctrl+C copy · Esc clear"),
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
