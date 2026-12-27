use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;

use super::inline::parse_inline_spans_with_ranges;
use super::links::sanitize_link_url;
use super::*;
use crate::theme::{ThemePalette, ThemePreset};
use crate::transcript::ThreadTranscript;

fn plain(lines: &[Line<'_>]) -> Vec<String> {
    lines
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect()
}

fn line_text(line: &Line<'_>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

#[test]
fn test_scheme_allowlist_and_sanitize_helper() {
    for valid in [
        "http://example.com",
        "https://example.com/a?b=1#c",
        "HTTP://EXAMPLE.COM/Path",
        "Https://example.com",
        "mailto:user@example.com",
        "MAILTO:User@Example.COM",
        "  https://example.com/trimmed  ",
    ] {
        assert!(is_allowed_link_url(valid), "expected allowed: {valid:?}");
        assert_eq!(sanitize_link_url(valid), Some(valid.trim()));
    }

    for rejected in [
        "",
        "   ",
        "http://",
        "https://",
        "https:///",
        "https://?q=1",
        "https://#frag",
        "https://example.com/a b",
        "<https://example.com/a b>",
        "mailto:",
        "mailto:a b@example.com",
        "file://",
        "file:///",
        "file:///home/richard/README.md",
        "file:///my%20doc.txt",
        "file:///my doc.txt",
        "FILE://localhost/tmp/test.txt",
        "file://localhost",
        "file://localhost/",
        "file://attacker.com/x",
        "file:////host/share",
        "file:///\\host\\share",
        "javascript:alert(1)",
        "JAVASCRIPT:alert(1)",
        "data:text/html,<script>alert(1)</script>",
        "vbscript:msgbox(1)",
        "ftp://example.com/file",
        "./README.md",
        "../secret",
        "/etc/passwd",
        "README.md",
        "https://example.com/a\nb",
        "https://example.com/a\rb",
        "https://example.com/a\tb",
        "https://example.com/a\x00b",
        "https://example.com/a\x1b[31m",
        "https://example.com/a\x7fb",
        "https://example.com/a\u{009c}b",
        "\nhttps://example.com",
        "https://example.com\n",
    ] {
        assert!(
            !is_allowed_link_url(rejected),
            "expected rejected: {rejected:?}"
        );
        assert_eq!(sanitize_link_url(rejected), None);
    }
}

#[test]
fn test_markdown_links_and_inline_code_inside_links() {
    let palette = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let md = "Run [`cargo test` now](https://example.com/docs) or <mailto:dev@example.com> and <https://rust-lang.org>";
    let tagged = render_markdown_tagged_with_width_and_theme(md, 120, &palette);
    let (lines, meta) = wrap_tagged_lines_with_meta(tagged, 120);
    assert_eq!(lines.len(), 1);
    let text = line_text(&lines[0]);
    assert_eq!(
        text,
        "Run cargo test now or mailto:dev@example.com and https://rust-lang.org"
    );

    let m = &meta[0];
    // "Run " is cols 0..=3, "cargo test now" is cols 4..=17
    assert_eq!(m.link_at(3), None);
    for col in 4..=17 {
        assert_eq!(
            m.link_at(col),
            Some("https://example.com/docs"),
            "col {col}"
        );
    }
    assert_eq!(m.link_at(18), None);

    // Inline code "cargo test" is cols 4..=13 inside the link.
    assert_eq!(m.inline_code_ranges.len(), 1);
    assert_eq!(m.inline_code_ranges[0].col_start, 4);
    assert_eq!(m.inline_code_ranges[0].col_end, 13);

    let code_span = lines[0]
        .spans
        .iter()
        .find(|s| s.content == "cargo test")
        .expect("inline code span missing");
    assert_eq!(code_span.style.fg, Some(palette.inline_code));
    assert!(code_span.style.add_modifier.contains(Modifier::UNDERLINED));

    let mail_start = text.find("mailto:dev@example.com").unwrap();
    assert_eq!(m.link_at(mail_start), Some("mailto:dev@example.com"));
    let rust_start = text.find("https://rust-lang.org").unwrap();
    assert_eq!(m.link_at(rust_start), Some("https://rust-lang.org"));
}

#[test]
fn test_adjacent_identical_links_do_not_coalesce_and_rejected_schemes_are_plain() {
    let (_, ranges) = parse_inline_spans_with_ranges(
        "[a](https://x.test)[b](https://x.test)",
        Style::default(),
        Color::White,
        Color::Reset,
        Color::Cyan,
        None,
    );
    assert_eq!(ranges.links.len(), 2);
    assert_ne!(ranges.links[0].id, ranges.links[1].id);
    assert_eq!((ranges.links[0].col_start, ranges.links[0].col_end), (0, 0));
    assert_eq!((ranges.links[1].col_start, ranges.links[1].col_end), (1, 1));

    let (spans, bad_ranges) = parse_inline_spans_with_ranges(
        "[xss](javascript:alert(1)) [data](data:text/html,hi) [rel](./README.md) [spoof](https://good.test)(javascript:evil)",
        Style::default(),
        Color::White,
        Color::Reset,
        Color::Cyan,
        None,
    );
    let _ = spans;

    let (bad_spans, bad_only) = parse_inline_spans_with_ranges(
        "[xss](javascript:alert(1)) [data](data:text/html,hi) [vb](vbscript:1) [rel](./README.md) [https://spoof.test](javascript:evil) [space](<https://example.com/a b>) [remote](file://attacker.com/x) [emptyhost](https:///) [c1](https://example.com/a\u{009c}b)",
        Style::default(),
        Color::White,
        Color::Reset,
        Color::Cyan,
        None,
    );
    assert!(bad_only.links.is_empty(), "expected no links: {bad_only:?}");
    assert!(
        bad_spans
            .iter()
            .all(|s| !s.style.add_modifier.contains(Modifier::UNDERLINED)
                && s.style.fg != Some(Color::Cyan)),
        "rejected schemes must render plain without underline/link color: {bad_spans:?}"
    );
    let joined: String = bad_spans.iter().map(|s| s.content.as_ref()).collect();
    assert_eq!(
        joined,
        "xss data vb rel https://spoof.test space remote emptyhost c1"
    );
    assert!(!bad_ranges.links.is_empty()); // sanity: the valid https link in the earlier string matched

    let (_, c1_bare) = parse_inline_spans_with_ranges(
        "https://example.com/a\u{009c}b",
        Style::default(),
        Color::White,
        Color::Reset,
        Color::Cyan,
        None,
    );
    assert_eq!(c1_bare.links.len(), 1);
    assert_eq!(c1_bare.links[0].url.as_ref(), "https://example.com/a");
}

#[test]
fn test_bare_url_autolinker_balanced_parens_punctuation_and_exclusions() {
    let palette = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let input = concat!(
        "See https://en.wikipedia.org/wiki/Rust_(programming_language). ",
        "Also (https://example.com/foo), (https://en.wikipedia.org/wiki/Rust_(lang)), ",
        "\"https://quoted.test/a\", 'https://single.test/b'; ",
        "http://[::1]:8080/api! and https://example.com/O'Reilly? ",
        "Skip `https://inside-code.test/a` and nothttps://joined.test."
    );

    let tagged = render_markdown_tagged_with_width_and_theme(input, 400, &palette);
    let (lines, meta) = wrap_tagged_lines_with_meta(tagged, 400);
    assert_eq!(lines.len(), 1);
    let text = line_text(&lines[0]);
    let m = &meta[0];

    let expected_urls = [
        "https://en.wikipedia.org/wiki/Rust_(programming_language)",
        "https://example.com/foo",
        "https://en.wikipedia.org/wiki/Rust_(lang)",
        "https://quoted.test/a",
        "https://single.test/b",
        "http://[::1]:8080/api",
        "https://example.com/O'Reilly",
    ];
    let actual_urls: Vec<&str> = m.link_ranges.iter().map(|r| r.url.as_ref()).collect();
    assert_eq!(actual_urls, expected_urls);

    for r in &m.link_ranges {
        assert_eq!(m.link_at(r.col_start), Some(r.url.as_ref()));
        assert_eq!(m.link_at(r.col_end), Some(r.url.as_ref()));
        assert!(text.contains(r.url.as_ref()));
    }

    let code_idx = text.find("https://inside-code.test/a").unwrap();
    assert_eq!(m.link_at(code_idx), None);
    let joined_idx = text.find("https://joined.test").unwrap();
    assert_eq!(m.link_at(joined_idx), None);

    let cjk = "詳細はhttps://example.com/docs。 （https://example.com/docs） 「https://example.com/a」、【https://example.com/b】；https://example.com/c！ (https://example.com/a(b)";
    let cjk_tagged = render_markdown_tagged_with_width_and_theme(cjk, 400, &palette);
    let (_, cjk_meta) = wrap_tagged_lines_with_meta(cjk_tagged, 400);
    let cjk_urls: Vec<&str> = cjk_meta[0]
        .link_ranges
        .iter()
        .map(|r| r.url.as_ref())
        .collect();
    assert_eq!(
        cjk_urls,
        vec![
            "https://example.com/docs",
            "https://example.com/docs",
            "https://example.com/a",
            "https://example.com/b",
            "https://example.com/c",
            "https://example.com/a(b)",
        ]
    );
}

#[test]
fn test_fenced_code_blocks_never_autolink_bare_urls() {
    let palette = ThemePalette::from_preset(ThemePreset::TokyoNight);
    let md =
        "```rust\n// https://example.com/in-rust\n```\n\n```\nhttps://example.com/in-plain\n```";
    let tagged = render_markdown_tagged_with_width_and_theme(md, 80, &palette);
    let (_, meta) = wrap_tagged_lines_with_meta(tagged, 80);
    assert!(
        meta.iter().all(|m| m.link_ranges.is_empty()),
        "fenced code blocks must never produce LinkRange: {meta:?}"
    );
}

#[test]
fn test_link_ranges_wrap_with_hanging_indents_accents_blockquotes_and_tables() {
    let palette = ThemePalette::from_preset(ThemePreset::TokyoNight);

    // 1. Assistant accent + bullet + long bare URL wrapping across rows with hanging indent
    let mut tr = ThreadTranscript::new();
    tr.append_assistant_chunk("- https://example.com/very/long/path/endpoint");
    let raw = tr.render_tagged_lines_with_options(16, &palette, true);
    let (wrapped, meta) = wrap_tagged_lines_with_meta(raw, 16);
    assert_eq!(
        plain(&wrapped),
        vec![
            "✦ •",
            "    https://exam",
            "    ple.com/very",
            "    /long/path/e",
            "    ndpoint",
        ]
    );
    assert!(meta[0].link_ranges.is_empty());
    for row in 1..wrapped.len() {
        assert_eq!(meta[row].link_at(0), None);
        assert_eq!(meta[row].link_at(3), None);
        let row_w = wrapped[row].width();
        for col in 4..row_w {
            assert_eq!(
                meta[row].link_at(col),
                Some("https://example.com/very/long/path/endpoint"),
                "row {row} col {col}"
            );
        }
        assert_eq!(meta[row].link_at(row_w), None);
    }

    // 2. User turn prompt "❯ " + wrapped link
    let mut user_tr = ThreadTranscript::new();
    user_tr.push_user("See [docs](https://example.com/user)");
    let u_raw = user_tr.render_tagged_lines_with_options(80, &palette, true);
    let (u_lines, u_meta) = wrap_tagged_lines_with_meta(u_raw, 80);
    assert_eq!(plain(&u_lines), vec!["❯ See docs"]);
    assert_eq!(u_meta[0].link_at(5), None);
    for col in 6..=9 {
        assert_eq!(u_meta[0].link_at(col), Some("https://example.com/user"));
    }
    assert_eq!(u_meta[0].link_at(10), None);

    // 3. Blockquote + unicode prefix + assistant ## Assistant marker
    let md = "## Assistant\n> 🚀 [go](https://example.com/bq)";
    let tagged_bq = render_markdown_tagged_with_width_and_theme(md, 80, &palette);
    let (bq_lines, bq_meta) = wrap_tagged_lines_with_meta(tagged_bq, 80);
    assert_eq!(plain(&bq_lines), vec!["✦ │ 🚀 go"]);
    // "✦ " (2) + "│ " (2) + "🚀" (2) + " " (1) = 7 -> "go" is cols 7..=8
    assert_eq!(bq_meta[0].link_at(6), None);
    assert_eq!(bq_meta[0].link_at(7), Some("https://example.com/bq"));
    assert_eq!(bq_meta[0].link_at(8), Some("https://example.com/bq"));
    assert_eq!(bq_meta[0].link_at(9), None);

    // 4. Table with explicit link and bare URL wrapping across cell lines
    let table_md = "| Name | URL |\n| --- | --- |\n| api | [open](https://example.com/api) |\n| bare | https://example.com/long/cell |";
    let tagged_tbl = render_markdown_tagged_with_width_and_theme(table_md, 30, &palette);
    let (tbl_lines, tbl_meta) = wrap_tagged_lines_with_meta(tagged_tbl, 30);
    let rendered_tbl = plain(&tbl_lines);
    let open_row = rendered_tbl
        .iter()
        .position(|l| l.contains("open"))
        .expect("table row with 'open' missing");
    let open_col = rendered_tbl[open_row].find("open").unwrap();
    // Convert byte offset to display col (note leading "│ " has multi-byte '│').
    let open_disp_col = str_display_width(&rendered_tbl[open_row][..open_col]);
    assert_eq!(tbl_meta[open_row].link_at(open_disp_col - 1), None);
    assert_eq!(
        tbl_meta[open_row].link_at(open_disp_col),
        Some("https://example.com/api")
    );
    assert_eq!(
        tbl_meta[open_row].link_at(open_disp_col + 3),
        Some("https://example.com/api")
    );
    assert_eq!(tbl_meta[open_row].link_at(open_disp_col + 4), None);

    let bare_rows: Vec<usize> = rendered_tbl
        .iter()
        .enumerate()
        .filter(|(_, l)| l.contains("https://") || l.contains("long/cell"))
        .map(|(i, _)| i)
        .collect();
    assert!(!bare_rows.is_empty());
    for r in bare_rows {
        assert!(
            tbl_meta[r]
                .link_ranges
                .iter()
                .any(|lr| lr.url.as_ref() == "https://example.com/long/cell"),
            "missing LinkRange on wrapped table row {r}: {:?}",
            rendered_tbl[r]
        );
    }
}
