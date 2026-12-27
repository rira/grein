use super::wrap::*;
use super::*;

fn plain(lines: &[Line<'_>]) -> Vec<String> {
    lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect()
}

fn lm(soft_wrapped: bool, joined_by_space: bool, hanging_indent_cols: usize) -> LineMeta {
    LineMeta {
        soft_wrapped,
        joined_by_space,
        hanging_indent_cols,
        ..LineMeta::default()
    }
}

#[test]
fn test_wrap_styled_lines_with_meta_space_vs_hard_newline() {
    let input = vec![Line::raw("alpha beta gamma"), Line::raw("second line")];
    let (lines, meta) = wrap_styled_lines_with_meta(input.clone(), 11);
    assert_eq!(lines.len(), meta.len());
    assert_eq!(plain(&lines), vec!["alpha beta", "gamma", "second line"]);
    assert_eq!(
        meta,
        vec![lm(false, false, 0), lm(true, true, 0), lm(false, false, 0)]
    );
    assert_eq!(wrap_styled_lines(input, 11), lines);
}

#[test]
fn test_wrap_styled_lines_with_meta_mid_token_url_and_mixed() {
    let url = "https://example.com/very/long/path/token";
    let (lines, meta) = wrap_styled_lines_with_meta(vec![Line::raw(url)], 14);
    assert_eq!(lines.len(), meta.len());
    assert_eq!(
        plain(&lines),
        vec!["https://exampl", "e.com/very/lon", "g/path/token"]
    );
    assert_eq!(
        meta,
        vec![lm(false, false, 0), lm(true, false, 0), lm(true, false, 0)]
    );

    let mixed = format!("See {url}");
    let (mixed_lines, mixed_meta) = wrap_styled_lines_with_meta(vec![Line::raw(mixed)], 14);
    assert_eq!(mixed_lines.len(), mixed_meta.len());
    assert_eq!(
        plain(&mixed_lines),
        vec!["See", "https://exampl", "e.com/very/lon", "g/path/token"]
    );
    assert_eq!(
        mixed_meta,
        vec![
            lm(false, false, 0),
            lm(true, true, 0),
            lm(true, false, 0),
            lm(true, false, 0),
        ]
    );
}

#[test]
fn test_wrap_styled_lines_with_meta_edge_cases_preserve_length_invariant() {
    let (empty_lines, empty_meta) = wrap_styled_lines_with_meta(Vec::new(), 10);
    assert!(empty_lines.is_empty());
    assert!(empty_meta.is_empty());

    let (zero_w, zero_meta) = wrap_styled_lines_with_meta(vec![Line::raw("abc def")], 0);
    assert_eq!(zero_w.len(), zero_meta.len());
    assert_eq!(zero_meta, vec![LineMeta::default()]);

    let (blank, blank_meta) = wrap_styled_lines_with_meta(vec![Line::raw("")], 10);
    assert_eq!(blank.len(), blank_meta.len());
    assert_eq!(blank_meta, vec![LineMeta::default()]);

    let (wide, wide_meta) = wrap_styled_lines_with_meta(vec![Line::raw("🦀🦀🦀🦀")], 5);
    assert_eq!(wide.len(), wide_meta.len());
    assert_eq!(plain(&wide), vec!["🦀🦀", "🦀🦀"]);
    assert_eq!(wide_meta, vec![lm(false, false, 0), lm(true, false, 0)]);
}

#[test]
fn test_wrap_unordered_and_ordered_bullet_hanging_indent_and_meta() {
    let (lines, meta) = wrap_styled_lines_with_meta(vec![Line::raw("• alpha beta gamma")], 12);
    assert_eq!(plain(&lines), vec!["• alpha beta", "  gamma"]);
    assert_eq!(meta, vec![lm(false, false, 0), lm(true, true, 2)]);

    let (accent_nested, accent_meta) =
        wrap_styled_lines_with_meta(vec![Line::raw("✦   • alpha beta gamma")], 16);
    assert_eq!(
        plain(&accent_nested),
        vec!["✦   • alpha beta", "      gamma"]
    );
    assert_eq!(accent_meta, vec![lm(false, false, 0), lm(true, true, 6)]);

    let (ordered, ordered_meta) =
        wrap_styled_lines_with_meta(vec![Line::raw("10. alpha beta gamma")], 14);
    assert_eq!(plain(&ordered), vec!["10. alpha beta", "    gamma"]);
    assert_eq!(ordered_meta, vec![lm(false, false, 0), lm(true, true, 4)]);
}

#[test]
fn test_wrap_bullet_narrow_width_clamp_and_non_bullet_exclusions() {
    let (narrow, narrow_meta) = wrap_styled_lines_with_meta(vec![Line::raw("• alpha beta")], 10);
    assert!(narrow.iter().all(|l| l.width() <= 10));
    assert!(narrow_meta.iter().all(|m| m.hanging_indent_cols == 0));

    for non_bullet in [
        "│ • code bullet line wraps",
        "│ 1. code numbered line wraps",
        "✦ │ • quoted bullet inside assistant",
        "+ added diff line wraps here",
        "- removed diff line wraps here",
        "┃ • blockquote bullet line wraps",
        "1234567890. ten digits wraps here",
    ] {
        let (lines, meta) = wrap_styled_lines_with_meta(vec![Line::raw(non_bullet)], 18);
        assert!(lines.len() > 1);
        assert!(
            meta.iter().all(|m| m.hanging_indent_cols == 0),
            "unexpected hanging indent for {non_bullet:?}: {meta:?}"
        );
    }
}

#[test]
fn test_wrap_bullet_adaptive_spacing_option_1a() {
    let short = vec![
        Line::raw("• one"),
        Line::raw("• two"),
        Line::raw("1. three"),
    ];
    let (short_lines, _) = wrap_styled_lines_with_meta(short, 20);
    assert_eq!(plain(&short_lines), vec!["• one", "• two", "1. three"]);

    // 2-line wrapped bullets retain hanging indent and stay tight together (0 blank rows)
    let two_line_bullets = vec![
        Line::raw("• first item wraps here"),
        Line::raw("• second item wraps too"),
        Line::raw("• third"),
    ];
    let (two_lines, two_meta) = wrap_styled_lines_with_meta(two_line_bullets, 16);
    assert_eq!(
        plain(&two_lines),
        vec![
            "• first item",
            "  wraps here",
            "• second item",
            "  wraps too",
            "• third",
        ]
    );
    assert_eq!(two_meta[1].hanging_indent_cols, 2);
    assert_eq!(two_meta[3].hanging_indent_cols, 2);

    // 3+ line prose bullets get a single blank row of breathing room
    let three_then_short = vec![
        Line::raw("• first item wraps into three rows"),
        Line::raw("• second"),
        Line::raw("• third"),
    ];
    let (tts_lines, tts_meta) = wrap_styled_lines_with_meta(three_then_short, 16);
    assert_eq!(
        plain(&tts_lines),
        vec![
            "• first item",
            "  wraps into",
            "  three rows",
            "",
            "• second",
            "• third",
        ]
    );
    assert_eq!(tts_meta[2].hanging_indent_cols, 2);
    assert_eq!(tts_meta[3], LineMeta::default());

    let short_then_three = vec![
        Line::raw("• first"),
        Line::raw("• second item wraps into three rows"),
    ];
    let (stt_lines, _) = wrap_styled_lines_with_meta(short_then_three, 16);
    assert_eq!(
        plain(&stt_lines),
        vec![
            "• first",
            "",
            "• second item",
            "  wraps into",
            "  three rows",
        ]
    );

    let already_spaced = vec![
        Line::raw("• first item wraps into three rows"),
        Line::raw(""),
        Line::raw("• second item wraps into three rows"),
    ];
    let (spaced_lines, _) = wrap_styled_lines_with_meta(already_spaced, 16);
    assert_eq!(
        plain(&spaced_lines),
        vec![
            "• first item",
            "  wraps into",
            "  three rows",
            "",
            "• second item",
            "  wraps into",
            "  three rows",
        ]
    );

    let bullet_then_prose = vec![
        Line::raw("• first item wraps into three rows"),
        Line::raw("Plain paragraph"),
    ];
    let (btp_lines, _) = wrap_styled_lines_with_meta(bullet_then_prose, 16);
    assert_eq!(
        plain(&btp_lines),
        vec![
            "• first item",
            "  wraps into",
            "  three rows",
            "Plain paragraph",
        ]
    );
}

#[test]
fn test_wrap_bullet_char_wrapped_long_url() {
    let (lines, meta) =
        wrap_styled_lines_with_meta(vec![Line::raw("• https://example.com/very/long/path")], 14);
    assert!(lines.iter().all(|l| l.width() <= 14));
    assert_eq!(
        plain(&lines),
        vec!["•", "  https://exam", "  ple.com/very", "  /long/path",]
    );
    assert_eq!(
        meta,
        vec![
            lm(false, false, 0),
            lm(true, true, 2),
            lm(true, false, 2),
            lm(true, false, 2),
        ]
    );
}

#[test]
fn narrow_table_preserves_borders_and_table_row_meta() {
    let md = "| A | B | C |\n| - | - | - |\n| 1 | 2 | 3 |";
    let theme = crate::theme::ThemePalette::default();
    let tagged = super::render_markdown_tagged_with_width_and_theme(md, 10, &theme);
    let (lines, meta) = super::wrap_tagged_lines_with_meta(tagged, 10);
    let rendered = plain(&lines);

    assert!(
        rendered
            .iter()
            .any(|l| l.starts_with('┌') && l.ends_with('┐')),
        "top border corrupted/wrapped in narrow viewport: {rendered:?}"
    );
    assert!(
        rendered
            .iter()
            .any(|l| l.starts_with('╞') && l.ends_with('╡')),
        "header separator corrupted/wrapped in narrow viewport: {rendered:?}"
    );
    assert!(
        rendered
            .iter()
            .any(|l| l.starts_with('└') && l.ends_with('┘')),
        "bottom border corrupted/wrapped in narrow viewport: {rendered:?}"
    );
    let row_meta_count = meta.iter().filter(|m| m.table_row.is_some()).count();
    assert_eq!(
        row_meta_count, 2,
        "expected TableRowMeta preserved on header and body rows even when 4*ncols+1 > max_width: {rendered:?}"
    );
}

#[test]
fn wrap_preserves_zwj_emoji_and_combining_grapheme_clusters() {
    let lines = super::wrap_styled_lines(vec![Line::raw("👨‍👩‍👧a")], 2);
    assert_eq!(
        plain(&lines),
        vec!["👨‍👩‍👧", "a"],
        "markdown wrapper must not split ZWJ emoji grapheme cluster"
    );

    let combining = super::wrap_styled_lines(vec![Line::raw("ae\u{0301}b")], 2);
    assert_eq!(
        plain(&combining),
        vec!["ae\u{0301}", "b"],
        "markdown wrapper must keep combining accent attached to base char"
    );
}

#[test]
fn wrap_preserves_link_ranges_after_zwj_emoji_and_vs16() {
    let theme = crate::theme::ThemePalette::default();

    for (input, width, expected_url) in [
        (
            "👨‍👩‍👧 a b [docs](https://example.com)",
            8,
            "https://example.com",
        ),
        (
            "👨‍👩‍👧 a b [docs](https://example.com)",
            20,
            "https://example.com",
        ),
        ("❤️ [docs](https://example.com)", 6, "https://example.com"),
        ("❤️ [docs](https://example.com)", 20, "https://example.com"),
    ] {
        let tagged = super::render_markdown_tagged_with_width_and_theme(input, width, &theme);
        let (lines, meta) = super::wrap_tagged_lines_with_meta(tagged, width);
        let texts = plain(&lines);
        let docs_row = texts
            .iter()
            .position(|l| l.contains("docs"))
            .unwrap_or_else(|| {
                panic!("missing docs row for {input:?} at width {width}: {texts:?}")
            });
        let docs_byte = texts[docs_row].find("docs").unwrap();
        let docs_col = super::str_display_width(&texts[docs_row][..docs_byte]);
        assert_eq!(meta[docs_row].link_at(docs_col), Some(expected_url));
        assert_eq!(meta[docs_row].link_at(docs_col + 3), Some(expected_url));
        assert_eq!(meta[docs_row].link_at(docs_col + 4), None);
    }
}
