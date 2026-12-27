use super::composer::*;
use super::*;
use crate::theme::ThemePreset;
use ratatui::backend::TestBackend;
use ratatui::style::Modifier;
use ratatui::Terminal;

#[test]
fn test_layout_composer_zero_and_single_width_with_cjk_emoji_and_tabs() {
    let zero = layout_composer_visual_rows("abc\t中😀", 3, Some(0));
    assert_eq!(zero.lines.len(), 1);
    assert_eq!(zero.cursor_col, 0);
    assert_eq!(zero.cursor_row, 0);

    let one = layout_composer_visual_rows("a\tb中😀c", 0, Some(1));
    assert!(one.lines.len() >= 5);
    assert_eq!(one.cursor_col, 0);

    let end_cursor = layout_composer_visual_rows("ab", 2, Some(2));
    assert_eq!(end_cursor.cursor_row, 1);
    assert_eq!(end_cursor.cursor_col, 0);

    assert_eq!(clip_to_display_width("a中b\nc", 3), "a中");
    assert_eq!(clip_to_display_width("😀x", 1), "");

    let backend = TestBackend::new(10, 4);
    let mut terminal = Terminal::new(backend).unwrap();
    let theme = ThemePalette::default();
    terminal
        .draw(|f| {
            render_composer_ghost_suffix(f, Rect::new(0, 0, 5, 2), 2, 0, "hello world", &theme);
            render_composer_ghost_suffix(f, Rect::new(0, 0, 0, 0), 0, 0, "hello", &theme);
            render_composer_ghost_suffix(f, Rect::new(0, 0, 5, 2), 5, 0, "hello", &theme);
        })
        .unwrap();
    let cell = &terminal.backend().buffer()[(2, 0)];
    assert_eq!(cell.symbol(), "h");
    assert_eq!(cell.fg, theme.ghost_text);
    assert_eq!(cell.bg, theme.panel_bg);
    assert!(cell.modifier.contains(Modifier::ITALIC));

    let ansi = ThemePalette::from_preset(ThemePreset::Ansi);
    terminal
        .draw(|f| {
            render_composer_ghost_suffix(f, Rect::new(0, 0, 5, 2), 1, 0, "ok", &ansi);
        })
        .unwrap();
    let ansi_cell = &terminal.backend().buffer()[(1, 0)];
    assert_eq!(ansi_cell.fg, ansi.ghost_text);
    assert_eq!(ansi_cell.bg, Color::Reset);
    assert!(ansi_cell.modifier.contains(Modifier::ITALIC));
}

#[test]
fn test_attachment_chips_formatting_and_rendering() {
    let png_b64 = "A".repeat(12 * 1024 * 4 / 3);
    let jpg_b64 = "B".repeat(48 * 1024 * 4 / 3);
    let attachments = vec![
        grein_core::ImageAttachment {
            mime_type: "image/png".to_string(),
            data_base64: png_b64,
            label: None,
        },
        grein_core::ImageAttachment {
            mime_type: "image/jpeg".to_string(),
            data_base64: jpg_b64,
            label: None,
        },
    ];
    assert_eq!(
        format_attachment_chip(1, &attachments[0]),
        "[img 1 · PNG · 12KB]"
    );
    assert_eq!(
        format_attachment_chip(2, &attachments[1]),
        "[img 2 · JPEG · 48KB]"
    );

    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let backend = TestBackend::new(60, 3);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            let rows =
                render_composer_attachment_chips(f, Rect::new(0, 0, 60, 3), &attachments, &theme);
            assert_eq!(rows, 1);
        })
        .unwrap();
    let row_text: String = (0..60)
        .map(|x| terminal.backend().buffer()[(x, 0)].symbol().to_string())
        .collect();
    assert!(
        row_text.contains("[img 1 · PNG · 12KB]  [img 2 · JPEG · 48KB]"),
        "{row_text}"
    );
    let first_cell = &terminal.backend().buffer()[(0, 0)];
    assert_eq!(first_cell.fg, theme.accent);
    assert_eq!(first_cell.bg, theme.selection_bg);

    // Narrow area clips cleanly with +1 overflow badge without panic
    let narrow = build_attachment_chips_line(&attachments, 25, &theme).unwrap();
    let narrow_text: String = narrow.spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(
        narrow_text.contains("[img 1 · PNG · 12KB]"),
        "{narrow_text}"
    );
    assert!(narrow_text.contains("+1"), "{narrow_text}");
}

#[test]
fn test_style_composer_markdown_and_stops_invariance() {
    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let sample = "Plain `*not italic*` ***both*** **bold** *ital* ~~strike~~\n```rust\n// comment\nlet x = 1;\n```\n```\nunlabeled\n```";
    let styles = style_composer_markdown(sample, &theme);
    assert_eq!(styles.len(), sample.len());

    let code_start = sample.find("*not italic*").unwrap();
    assert_eq!(styles[code_start - 1].fg, Some(theme.muted));
    assert_eq!(styles[code_start].fg, Some(theme.inline_code));
    assert_eq!(styles[code_start].bg, None);
    assert!(!styles[code_start].add_modifier.contains(Modifier::ITALIC));

    let mut chip_overrides = std::collections::BTreeMap::new();
    chip_overrides.insert("inline_code_bg".to_string(), "#292e42".to_string());
    let chip_theme = ThemePalette::from_prefs(Some("tokyo-night"), &chip_overrides);
    let chip_styles = style_composer_markdown("hi `code`", &chip_theme);
    let chip_idx = "hi `code`".find("code").unwrap();
    assert_eq!(chip_styles[chip_idx].fg, Some(chip_theme.inline_code));
    assert_eq!(chip_styles[chip_idx].bg, Some(Color::Rgb(0x29, 0x2e, 0x42)));

    let both_start = sample.find("both").unwrap();
    assert!(styles[both_start]
        .add_modifier
        .contains(Modifier::BOLD | Modifier::ITALIC));
    assert_eq!(styles[both_start - 1].fg, Some(theme.muted));

    let bold_start = sample.find("bold").unwrap();
    assert!(styles[bold_start].add_modifier.contains(Modifier::BOLD));

    let ital_start = sample.find("ital*").unwrap();
    assert!(styles[ital_start].add_modifier.contains(Modifier::ITALIC));

    let strike_start = sample.find("strike").unwrap();
    assert!(styles[strike_start]
        .add_modifier
        .contains(Modifier::CROSSED_OUT));

    let comment_start = sample.find("// comment").unwrap();
    assert_eq!(styles[comment_start].fg, Some(theme.code_comment));

    let unlab_start = sample.find("unlabeled").unwrap();
    assert_eq!(styles[unlab_start].fg, Some(theme.inline_code));
    assert_eq!(styles[unlab_start].bg, None);
    assert!(styles[unlab_start].add_modifier.contains(Modifier::DIM));

    let mut transparent = ThemePalette::from_preset(ThemePreset::Ansi);
    transparent.text = Color::White;
    let trans_styles = style_composer_markdown("```rust\nlet x = 1;\n```", &transparent);
    let x_idx = "```rust\nlet x = 1;\n```".find('x').unwrap();
    assert_eq!(trans_styles[x_idx].fg, Some(Color::Reset));

    let ansi = ThemePalette::from_preset(ThemePreset::Ansi);
    let ansi_styles = style_composer_markdown("hi `code`", &ansi);
    let ansi_code_idx = "hi `code`".find("code").unwrap();
    assert_eq!(ansi_styles[ansi_code_idx].fg, Some(Color::Magenta));
    assert_eq!(ansi_styles[ansi_code_idx].bg, None);

    for width in [None, Some(12), Some(20), Some(40)] {
        for pos in [0, 10, sample.len() / 2, sample.len()] {
            let plain = layout_composer_visual_rows(sample, pos, width);
            let styled = layout_composer_visual_rows_styled(sample, pos, width, Some(&theme));
            assert_eq!(plain.lines.len(), styled.lines.len());
            assert_eq!(plain.cursor_col, styled.cursor_col);
            assert_eq!(plain.cursor_row, styled.cursor_row);
            assert_eq!(plain.rows.len(), styled.rows.len());
            for (p_row, s_row) in plain.rows.iter().zip(styled.rows.iter()) {
                assert_eq!(p_row.stops, s_row.stops);
            }
        }
    }
}

#[test]
fn test_composer_gutter_width_and_prompt_render() {
    assert_eq!(composer_gutter_width(0), 0);
    assert_eq!(composer_gutter_width(3), 0);
    assert_eq!(composer_gutter_width(4), COMPOSER_PROMPT_GUTTER_WIDTH);
    assert_eq!(composer_text_width(0), 0);
    assert_eq!(composer_text_width(5), 3);
    assert_eq!(composer_text_width(6), 2);
    assert_eq!(composer_text_width(80), 76);

    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let backend = TestBackend::new(10, 2);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|f| {
            render_composer_prompt_gutter(f, Rect::new(0, 0, 2, 1), true, &theme);
            render_composer_prompt_gutter(f, Rect::new(0, 1, 2, 1), false, &theme);
            render_composer_prompt_gutter(f, Rect::new(0, 0, 1, 1), true, &theme);
        })
        .unwrap();
    let buf = terminal.backend().buffer();
    assert_eq!(buf[(0, 0)].symbol(), "ᛇ");
    assert_eq!(buf[(1, 0)].symbol(), " ");
    assert_eq!(buf[(0, 0)].fg, theme.accent);
    assert!(buf[(0, 0)].modifier.contains(Modifier::BOLD));

    assert_eq!(buf[(0, 1)].symbol(), "ᛇ");
    assert_eq!(buf[(0, 1)].fg, theme.muted);
    assert!(!buf[(0, 1)].modifier.contains(Modifier::BOLD));
}

#[test]
fn composer_layout_preserves_zwj_grapheme_and_wide_cursor_col() {
    let input = "👨‍👩‍👧a";
    let cursor_at_a = "👨‍👩‍👧".len();
    let layout = layout_composer_visual_rows(input, cursor_at_a, Some(2));
    let rendered: Vec<String> = layout
        .lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert_eq!(
        rendered,
        vec!["👨‍👩‍👧", "a"],
        "ZWJ emoji must not split across wrapped lines: {rendered:?}"
    );
    assert_eq!((layout.cursor_row, layout.cursor_col), (1, 0));
}

#[test]
fn test_composer_markdown_unlocks_extended_languages_and_multiline_state() {
    let tokyo = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let syn = crate::syntax::SyntaxPalette::from_theme(&tokyo);
    let samples = [
        (
            "java",
            "```java\n/* start\n   mid */\npublic class App {\n  String s = \"ok\";\n}\n```",
            "mid",
            syn.comment,
            "public",
            syn.keyword,
        ),
        (
            "css",
            "```css\n/* start\n   mid */\nbody { color: #fff; }\n```",
            "mid",
            syn.comment,
            "color",
            syn.attribute,
        ),
        (
            "html",
            "```html\n<!-- start\n   mid -->\n<div class=\"a\">x</div>\n```",
            "mid",
            syn.comment,
            "div",
            syn.attribute,
        ),
        (
            "ruby",
            "```ruby\n# note\nputs <<~TXT\n  hello\nTXT\ndef go; end\n```",
            "hello",
            syn.string,
            "def",
            syn.keyword,
        ),
        (
            "dockerfile",
            "```dockerfile\n# note\nFROM alpine:3.19\nRUN echo \"ok\"\n```",
            "# note",
            syn.comment,
            "FROM",
            syn.keyword,
        ),
        (
            "hcl",
            "```hcl\n/* start\n   mid */\nresource \"x\" \"y\" {\n  a = \"b\"\n}\n```",
            "mid",
            syn.comment,
            "\"b\"",
            syn.string,
        ),
    ];

    for (lang, md, multi_needle, multi_fg, tok_needle, tok_fg) in samples {
        let styles = style_composer_markdown(md, &tokyo);
        assert_eq!(styles.len(), md.len(), "length mismatch for {lang}");
        let multi_idx = md.find(multi_needle).unwrap();
        assert_eq!(
            styles[multi_idx].fg,
            Some(multi_fg),
            "multiline state fg mismatch for {lang} at {multi_needle:?}"
        );
        let tok_idx = md.find(tok_needle).unwrap();
        assert_eq!(
            styles[tok_idx].fg,
            Some(tok_fg),
            "token fg mismatch for {lang} at {tok_needle:?}"
        );
        assert!(
            !styles[tok_idx].add_modifier.contains(Modifier::DIM),
            "{lang} should not fall back to plain DIM styling"
        );
    }
}

#[test]
fn test_composer_markdown_theme_palettes_info_suffixes_and_unclosed_fences() {
    let md = "```rust,no_run\nlet ident = 1;\n```\n```ts:src/app.ts\nconst s = \"hi\";\n```\n```python{hl=1}\ndef fn_name():\n  return 1\n```\n```ansi\n\x1b[31mred\x1b[0m\n```\n```java\n/* open\nstill comment */\npublic class Live {}";
    for preset in [
        ThemePreset::TokyoNight,
        ThemePreset::CatppuccinLatte,
        ThemePreset::GruvboxDark,
        ThemePreset::Ansi,
    ] {
        let theme = ThemePalette::from_preset(preset);
        let styles = style_composer_markdown(md, &theme);
        assert_eq!(styles.len(), md.len());

        let let_idx = md.find("let").unwrap();
        assert_eq!(styles[let_idx].fg, Some(theme.accent_secondary));

        let ident_idx = md.find("ident").unwrap();
        if let Some(expected_text) = super::layout::theme_text_fg(&theme) {
            assert_eq!(styles[ident_idx].fg, Some(expected_text), "{preset:?}");
        } else {
            assert_eq!(styles[ident_idx].fg, Some(Color::Reset), "{preset:?}");
        }

        let str_idx = md.find("\"hi\"").unwrap();
        assert_eq!(styles[str_idx].fg, Some(theme.success), "{preset:?}");

        let def_idx = md.find("def").unwrap();
        assert_eq!(
            styles[def_idx].fg,
            Some(theme.accent_secondary),
            "{preset:?}"
        );

        let ansi_idx = md.find("red").unwrap();
        assert_eq!(styles[ansi_idx].fg, Some(theme.inline_code), "{preset:?}");
        assert!(styles[ansi_idx].add_modifier.contains(Modifier::DIM));

        let live_comment_idx = md.find("still comment").unwrap();
        assert_eq!(
            styles[live_comment_idx].fg,
            Some(theme.code_comment),
            "unclosed streaming fence should highlight multi-line comment for {preset:?}"
        );

        let live_kw_idx = md.find("public").unwrap();
        assert_eq!(
            styles[live_kw_idx].fg,
            Some(theme.accent_secondary),
            "{preset:?}"
        );
    }

    let unclosed = "```java\npublic class Stream {}";
    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let layout =
        layout_composer_visual_rows_styled(unclosed, unclosed.len(), Some(80), Some(&theme));
    let rendered: Vec<String> = layout
        .lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert_eq!(rendered, vec!["```java", "public class Stream {}"]);
}

#[test]
fn test_composer_leading_command_highlighting_and_invariance() {
    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);

    for (sample, cmd_len) in [
        ("/goal fix bug", "/goal".len()),
        ("/update-nix", "/update-nix".len()),
        ("/foo:bar arg", "/foo:bar".len()),
    ] {
        let styles = style_composer_markdown(sample, &theme);
        assert_eq!(styles.len(), sample.len());
        for s in &styles[..cmd_len] {
            assert_eq!(s.fg, Some(theme.accent), "{sample}");
            assert!(s.add_modifier.contains(Modifier::BOLD), "{sample}");
        }
        for s in &styles[cmd_len..] {
            assert_eq!(s.fg, Some(theme.user_text), "{sample}");
            assert!(!s.add_modifier.contains(Modifier::BOLD), "{sample}");
        }
    }

    let inline_args = "  /goal fix `code` now";
    let inline_styles = style_composer_markdown(inline_args, &theme);
    assert_eq!(inline_styles[0].fg, Some(theme.user_text));
    assert_eq!(inline_styles[1].fg, Some(theme.user_text));
    let cmd_start = inline_args.find("/goal").unwrap();
    let cmd_end = cmd_start + "/goal".len();
    for s in &inline_styles[cmd_start..cmd_end] {
        assert_eq!(s.fg, Some(theme.accent));
        assert!(s.add_modifier.contains(Modifier::BOLD));
    }
    let fix_idx = inline_args.find("fix").unwrap();
    assert_eq!(inline_styles[fix_idx].fg, Some(theme.user_text));
    let code_idx = inline_args.find("code").unwrap();
    assert_eq!(inline_styles[code_idx - 1].fg, Some(theme.muted));
    assert_eq!(inline_styles[code_idx].fg, Some(theme.inline_code));

    for (sample, cmd_len) in [
        ("/:clear", "/:clear".len()),
        ("/:btw question", "/:btw".len()),
        ("/:settings", "/:settings".len()),
        ("/:?", "/:?".len()),
    ] {
        let styles = style_composer_markdown(sample, &theme);
        for s in &styles[..cmd_len] {
            assert_eq!(s.fg, Some(theme.accent_secondary), "{sample}");
            assert!(s.add_modifier.contains(Modifier::BOLD), "{sample}");
        }
        for s in &styles[cmd_len..] {
            assert_eq!(s.fg, Some(theme.user_text), "{sample}");
            assert!(!s.add_modifier.contains(Modifier::BOLD), "{sample}");
        }
    }

    let shell = "!git status";
    let shell_styles = style_composer_markdown(shell, &theme);
    for s in &shell_styles[.."!git".len()] {
        assert_eq!(s.fg, Some(theme.warning));
        assert!(s.add_modifier.contains(Modifier::BOLD));
    }
    for s in &shell_styles["!git".len()..] {
        assert_eq!(s.fg, Some(theme.user_text));
        assert!(!s.add_modifier.contains(Modifier::BOLD));
    }

    for non_cmd in [
        "/home/richard/projects/grein",
        "/tmp/test.txt",
        "/",
        "/:",
        "!",
        "!   git",
        "/:foo:bar",
        "   ",
        "hello\n/goal",
    ] {
        let styles = style_composer_markdown(non_cmd, &theme);
        assert_eq!(styles.len(), non_cmd.len());
        for s in &styles {
            assert_eq!(s.fg, Some(theme.user_text), "{non_cmd:?}");
            assert!(!s.add_modifier.contains(Modifier::BOLD), "{non_cmd:?}");
        }
    }

    let multi = "/plan outline steps\n```rust\nlet x = 1;\n```\n/:not-a-cmd";
    let plan_end = "/plan".len();
    let outline_idx = multi.find("outline").unwrap();
    let let_idx = multi.find("let").unwrap();
    let trailing_idx = multi.find("/:not-a-cmd").unwrap();
    for preset in [
        ThemePreset::TokyoNight,
        ThemePreset::CappuccinoDark,
        ThemePreset::MochaDark,
        ThemePreset::Ansi,
        ThemePreset::RosePineDawn,
    ] {
        let preset_theme = ThemePalette::from_preset(preset);
        let styles = style_composer_markdown(multi, &preset_theme);
        assert_eq!(styles.len(), multi.len(), "{preset:?}");
        assert_eq!(styles[0].fg, Some(preset_theme.accent), "{preset:?}");
        assert!(
            styles[0].add_modifier.contains(Modifier::BOLD),
            "{preset:?}"
        );
        assert_eq!(
            styles[plan_end].fg,
            Some(preset_theme.user_text),
            "{preset:?}"
        );
        assert_eq!(
            styles[outline_idx].fg,
            Some(preset_theme.user_text),
            "{preset:?}"
        );
        assert_eq!(
            styles[let_idx].fg,
            Some(preset_theme.accent_secondary),
            "{preset:?}"
        );
        assert_eq!(
            styles[trailing_idx].fg,
            Some(preset_theme.user_text),
            "{preset:?}"
        );
        assert!(
            !styles[trailing_idx].add_modifier.contains(Modifier::BOLD),
            "{preset:?}"
        );

        for width in [None, Some(8), Some(18), Some(80)] {
            for pos in [0, 3, multi.len() / 2, multi.len()] {
                let plain = layout_composer_visual_rows(multi, pos, width);
                let styled =
                    layout_composer_visual_rows_styled(multi, pos, width, Some(&preset_theme));
                assert_eq!(plain.lines.len(), styled.lines.len(), "{preset:?}");
                assert_eq!(plain.cursor_col, styled.cursor_col, "{preset:?}");
                assert_eq!(plain.cursor_row, styled.cursor_row, "{preset:?}");
                assert_eq!(plain.rows.len(), styled.rows.len(), "{preset:?}");
                for (p_row, s_row) in plain.rows.iter().zip(styled.rows.iter()) {
                    assert_eq!(p_row.stops, s_row.stops, "{preset:?}");
                }
            }
        }
    }
}

#[test]
fn busy_composer_top_border_cjk_emoji_preview_never_collides_with_busy_hint() {
    use crate::app::{AppState, ThreadItem};
    use crate::transcript::UserTurnStatus;

    let mut app = AppState::default();
    app.thread_store.active_thread_id = "t1".to_string();
    app.thread_store.threads = vec![ThreadItem {
        id: "t1".to_string(),
        title: "One".to_string(),
        custom_name: None,
        anchors: Vec::new(),
    }];
    app.thread_store
        .thread_statuses
        .insert("t1".to_string(), "streaming".to_string());
    app.thread_store
        .thread_blocks
        .entry("t1".to_string())
        .or_default()
        .push_user_with_status(
            "你好世界你好世界🚀🔥✨🎉",
            Some("u1".into()),
            UserTurnStatus::Active,
        );

    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let mut term = Terminal::new(TestBackend::new(66, 5)).unwrap();
    term.draw(|f| {
        let layout = layout_composer_visual_rows_styled("", 0, Some(64), Some(&theme));
        render_composer_pane(f, Rect::new(0, 0, 66, 5), &app, &theme, "t1", true, layout);
    })
    .unwrap();
    let read_row = |buf: &ratatui::buffer::Buffer, width: u16| -> String {
        let mut s = String::new();
        let mut x = 0u16;
        while x < width {
            let sym = buf[(x, 0)].symbol();
            s.push_str(sym);
            let w = crate::markdown::str_display_width(sym).max(1) as u16;
            x += w;
        }
        s
    };

    let top_row = read_row(term.backend().buffer(), 66);
    assert!(
        top_row.contains("● \"你好世界…\" "),
        "CJK active preview must truncate to display-width budget cleanly: {top_row:?}"
    );
    assert!(
        top_row.contains("Enter queue · Ctrl+Enter steer · Ctrl+C cancel"),
        "CJK/emoji active preview must not collide with right busy_hint: {top_row:?}"
    );

    // Cancelling preview with emoji must also clip by display width without colliding
    app.thread_store
        .cancelling_threads
        .insert("t1".to_string(), "🚀🔥✨🎉🦀🌟".to_string());
    let mut cancel_term = Terminal::new(TestBackend::new(78, 5)).unwrap();
    cancel_term
        .draw(|f| {
            let layout = layout_composer_visual_rows_styled("", 0, Some(76), Some(&theme));
            render_composer_pane(f, Rect::new(0, 0, 78, 5), &app, &theme, "t1", true, layout);
        })
        .unwrap();
    let cancel_row = read_row(cancel_term.backend().buffer(), 78);
    assert!(
        cancel_row.contains("⊘ Cancelling \"🚀🔥✨🎉…\" "),
        "cancelling emoji preview must fit display-width budget: {cancel_row:?}"
    );
    assert!(
        cancel_row.contains("Enter queue · Ctrl+Enter steer · Ctrl+C cancel"),
        "cancelling emoji preview must not collide with right busy_hint: {cancel_row:?}"
    );
}

#[test]
fn empty_composer_placeholder_respects_width_tiers_and_hides_when_typed() {
    use crate::app::AppState;

    let render_text_row = |app: &AppState, width: u16| -> (String, Color, Modifier) {
        let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
        let text_w = composer_text_width(width);
        let mut term = Terminal::new(TestBackend::new(width, 3)).unwrap();
        term.draw(|f| {
            let layout = layout_composer_visual_rows_styled(
                &app.composer.input_buffer,
                app.composer.cursor_position,
                Some(usize::from(text_w)),
                Some(&theme),
            );
            render_composer_pane(
                f,
                Rect::new(0, 0, width, 3),
                app,
                &theme,
                "t1",
                true,
                layout,
            );
        })
        .unwrap();
        let buf = term.backend().buffer();
        let mut row = String::new();
        let mut x = 0u16;
        while x < width {
            let sym = buf[(x, 1)].symbol();
            row.push_str(sym);
            let w = crate::markdown::str_display_width(sym).max(1) as u16;
            x += w;
        }
        let cell = &buf[(3, 1)];
        (row, cell.fg, cell.modifier)
    };

    let mut app = AppState::default();
    let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);

    for width in [60u16, 40, 28] {
        let (row, fg, modifier) = render_text_row(&app, width);
        assert!(
            row.contains("Message agent... (/:)"),
            "width {width} (text_area >= 24) should show full minimal placeholder: {row:?}"
        );
        assert_eq!(fg, theme.muted);
        assert!(modifier.contains(Modifier::ITALIC));
    }

    for width in [27u16, 20, 16] {
        let (row, fg, modifier) = render_text_row(&app, width);
        assert!(
            row.contains("Message..."),
            "width {width} (text_area in 12..24) should show compact placeholder: {row:?}"
        );
        assert!(
            !row.contains("Message agent... (/:)"),
            "width {width} must not show full placeholder: {row:?}"
        );
        assert_eq!(fg, theme.muted);
        assert!(modifier.contains(Modifier::ITALIC));
    }

    let (too_narrow, _, _) = render_text_row(&app, 15);
    assert!(
        !too_narrow.contains("Message"),
        "width 15 (text_area < 12) should omit placeholder: {too_narrow:?}"
    );

    app.composer.input_buffer = "hi".to_string();
    app.composer.cursor_position = 2;
    let (typed_row, _, _) = render_text_row(&app, 40);
    assert!(typed_row.contains("hi"), "{typed_row:?}");
    assert!(
        !typed_row.contains("Message"),
        "placeholder must hide when input_buffer is non-empty: {typed_row:?}"
    );
}
