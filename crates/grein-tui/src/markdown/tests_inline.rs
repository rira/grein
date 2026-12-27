use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::inline::{parse_inline_spans, parse_inline_spans_with_ranges};
use super::{render_markdown_tagged_with_width_and_theme, wrap_tagged_lines_with_meta};
use crate::theme::{ThemePalette, ThemePreset};

fn joined(spans: &[Span<'_>]) -> String {
    spans.iter().map(|s| s.content.as_ref()).collect()
}

fn line_text(line: &Line<'_>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

#[test]
fn test_markdown_inline_links_and_image_rendering() {
    let spans = parse_inline_spans("See [README.md](https://example.com/README.md) for details.");
    assert_eq!(joined(&spans), "See README.md for details.");
    let link_span = spans
        .iter()
        .find(|s| s.content == "README.md")
        .expect("link label span missing");
    assert_eq!(link_span.style.fg, Some(Color::Cyan));
    assert!(link_span.style.add_modifier.contains(Modifier::UNDERLINED));

    let parens = parse_inline_spans("[Rust](https://en.wikipedia.org/wiki/Rust_(lang))");
    assert_eq!(joined(&parens), "Rust");
    assert!(parens[0].style.add_modifier.contains(Modifier::UNDERLINED));

    let nested = parse_inline_spans("_wrap [**bold** `code` café 🚀](https://example.com/a_b_)_");
    assert_eq!(joined(&nested), "wrap bold code café 🚀");
    assert!(nested.iter().any(|s| {
        s.content == "bold"
            && s.style.fg == Some(Color::Cyan)
            && s.style.add_modifier.contains(Modifier::BOLD)
            && s.style.add_modifier.contains(Modifier::ITALIC)
            && s.style.add_modifier.contains(Modifier::UNDERLINED)
    }));
    assert!(nested.iter().any(|s| {
        s.content == "code"
            && s.style.fg == Some(Color::White)
            && s.style.bg.is_none()
            && s.style.add_modifier.contains(Modifier::UNDERLINED)
    }));

    let img = parse_inline_spans("Pic: ![arch diagram](https://example.com/a.png) ![](x.png)");
    assert_eq!(joined(&img), "Pic: [img: arch diagram] [img]");
}

#[test]
fn test_markdown_inline_links_preserve_backticks_arrays_and_malformed_text() {
    let code = parse_inline_spans("Keep `[a](b)` literal and plain [array] too.");
    assert_eq!(joined(&code), "Keep [a](b) literal and plain [array] too.");
    assert!(code.iter().any(|s| s.content == "[a](b)"
        && s.style.fg == Some(Color::White)
        && s.style.bg.is_none()));

    for raw in [
        "[empty]()",
        "[](example.com)",
        "[space](foo bar)",
        "[newline](foo\nbar)",
        "[unclosed](foo",
        "[sep] (example.com)",
    ] {
        let spans = parse_inline_spans(raw);
        assert_eq!(joined(&spans), raw, "expected literal fallback for {raw:?}");
        assert!(
            spans
                .iter()
                .all(|s| !s.style.add_modifier.contains(Modifier::UNDERLINED)),
            "malformed link must not be underlined: {raw:?}"
        );
    }

    for raw in [
        "[](https://example.com)",
        "[space](https://example.com/a b)",
        "[newline](https://example.com/a\nb)",
        "[unclosed](https://example.com/a",
        "[sep] (https://example.com)",
    ] {
        let spans = parse_inline_spans(raw);
        assert_eq!(joined(&spans), raw, "expected literal fallback for {raw:?}");
        assert!(
            !spans[0].style.add_modifier.contains(Modifier::UNDERLINED),
            "malformed link bracket prefix must not be underlined: {raw:?}"
        );
    }
}

#[test]
fn test_leading_whitespace_shifts_link_and_inline_code_column_ranges() {
    let (spans, ranges) = parse_inline_spans_with_ranges(
        "  `code` [click](https://example.com)",
        Style::default(),
        Color::White,
        Color::Reset,
        Color::Cyan,
        None,
    );
    assert_eq!(joined(&spans), "  code click");
    assert_eq!(ranges.code.len(), 1);
    assert_eq!((ranges.code[0].col_start, ranges.code[0].col_end), (2, 5));
    assert_eq!(ranges.links.len(), 1);
    assert_eq!(
        (ranges.links[0].col_start, ranges.links[0].col_end),
        (7, 11)
    );
    assert_eq!(ranges.links[0].url.as_ref(), "https://example.com");

    let (click_spans, click_ranges) = parse_inline_spans_with_ranges(
        "  [click](https://example.com)",
        Style::default(),
        Color::White,
        Color::Reset,
        Color::Cyan,
        None,
    );
    assert_eq!(joined(&click_spans), "  click");
    assert_eq!(click_ranges.links.len(), 1);
    assert_eq!(
        (
            click_ranges.links[0].col_start,
            click_ranges.links[0].col_end
        ),
        (2, 6)
    );

    let palette = ThemePalette::from_preset(ThemePreset::TokyoNight);

    let tagged_list =
        render_markdown_tagged_with_width_and_theme("-   https://example.com", 80, &palette);
    let (wrapped_list, meta_list) = wrap_tagged_lines_with_meta(tagged_list, 80);
    assert_eq!(line_text(&wrapped_list[0]), "•   https://example.com");
    assert_eq!(meta_list[0].link_at(3), None);
    assert_eq!(meta_list[0].link_at(4), Some("https://example.com"));
    assert_eq!(meta_list[0].link_at(22), Some("https://example.com"));
    assert_eq!(meta_list[0].link_at(23), None);

    let tagged_cont = render_markdown_tagged_with_width_and_theme(
        "- item\n  see https://example.com",
        80,
        &palette,
    );
    let (wrapped_cont, meta_cont) = wrap_tagged_lines_with_meta(tagged_cont, 80);
    assert_eq!(line_text(&wrapped_cont[1]), "  see https://example.com");
    assert_eq!(meta_cont[1].link_at(5), None);
    assert_eq!(meta_cont[1].link_at(6), Some("https://example.com"));
    assert_eq!(meta_cont[1].link_at(24), Some("https://example.com"));
    assert_eq!(meta_cont[1].link_at(25), None);
}
