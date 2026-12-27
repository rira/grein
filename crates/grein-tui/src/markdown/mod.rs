mod ansi;
mod inline;
mod links;
mod parser;
mod table;
mod table_meta;
mod wrap;

pub use ansi::{
    default_ansi_renderer, render_ansi_text, render_ansi_text_with_theme, AnsiLineRenderer,
};
pub use inline::parse_inline_spans;
pub use links::{is_allowed_link_url, sanitize_link_url};
pub use table_meta::{InlineCodeRange, LinkRange, TableCellMeta, TableRowMeta};
pub(crate) use wrap::{char_display_width, next_grapheme_len, str_display_width};
pub use wrap::{
    wrap_styled_line, wrap_styled_line_with_meta, wrap_styled_lines,
    wrap_styled_lines_plain_with_meta, wrap_styled_lines_with_meta, wrap_tagged_lines_with_meta,
    CodeCopyTarget, LineMeta, WrappableLine,
};

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use crate::syntax::{default_highlighter, CodeSyntaxHighlighter};
use crate::theme::{ThemePalette, ThemePreset};
pub(crate) use inline::{
    find_closing_backtick_run, find_closing_single_star, find_closing_star_run,
    find_closing_tilde_run,
};
use parser::PulldownMarkdownParser;

/// Narrow outbound port for parsing and rendering markdown documents and inline spans.
pub trait MarkdownDocumentParser: Send + Sync {
    /// Renders a markdown document into tagged, wrappable terminal lines.
    #[allow(clippy::too_many_arguments)]
    fn render_document(
        &self,
        markdown: &str,
        max_width: Option<usize>,
        theme: &ThemePalette,
        base_style: Style,
        allow_role_markers: bool,
        highlighter: &dyn CodeSyntaxHighlighter,
        ansi_renderer: &dyn AnsiLineRenderer,
    ) -> Vec<WrappableLine>;

    /// Parses inline markdown formatting into styled spans.
    fn parse_inline_spans(
        &self,
        text: &str,
        base: Style,
        inline_code_color: Color,
        link_color: Color,
        arrow_color: Option<Color>,
    ) -> Vec<Span<'static>>;
}

static DEFAULT_MARKDOWN_PARSER: PulldownMarkdownParser = PulldownMarkdownParser;

/// Returns the default `MarkdownDocumentParser` implementation backed by `pulldown-cmark`.
pub fn default_markdown_parser() -> &'static dyn MarkdownDocumentParser {
    &DEFAULT_MARKDOWN_PARSER
}

pub fn render_markdown_lines(markdown: &str) -> Vec<Line<'static>> {
    let ansi = ThemePalette::from_preset(ThemePreset::Ansi);
    render_markdown_internal(markdown, None, &ansi, Style::default(), true)
        .into_iter()
        .map(|w| w.line)
        .collect()
}

pub fn render_markdown_lines_with_width(markdown: &str, max_width: usize) -> Vec<Line<'static>> {
    let ansi = ThemePalette::from_preset(ThemePreset::Ansi);
    render_markdown_lines_with_width_and_theme(markdown, max_width, &ansi)
}

pub fn render_markdown_lines_with_width_and_theme(
    markdown: &str,
    max_width: usize,
    theme: &ThemePalette,
) -> Vec<Line<'static>> {
    render_markdown_tagged_with_width_and_theme(markdown, max_width, theme)
        .into_iter()
        .map(|w| w.line)
        .collect()
}

pub(crate) fn render_markdown_tagged_with_width_and_theme(
    markdown: &str,
    max_width: usize,
    theme: &ThemePalette,
) -> Vec<WrappableLine> {
    render_markdown_tagged_with_options(markdown, max_width, theme, true)
}

pub(crate) fn render_markdown_tagged_with_options(
    markdown: &str,
    max_width: usize,
    theme: &ThemePalette,
    allow_role_markers: bool,
) -> Vec<WrappableLine> {
    let text_base = crate::render::theme_text_style(theme);
    render_markdown_internal(
        markdown,
        Some(max_width),
        theme,
        text_base,
        allow_role_markers,
    )
}

pub(crate) fn render_user_markdown_tagged_with_width_and_theme(
    markdown: &str,
    max_width: Option<usize>,
    theme: &ThemePalette,
) -> Vec<WrappableLine> {
    render_markdown_internal(
        markdown,
        max_width,
        theme,
        Style::default().fg(theme.user_text),
        false,
    )
}

pub(super) fn fence_header_prefix(lang: &str) -> String {
    if lang.is_empty() {
        "╭───".to_string()
    } else {
        format!("╭─ {lang} ─")
    }
}

pub(super) fn open_fence_header(
    lang: &str,
    theme: &ThemePalette,
    show_copy_icon: bool,
) -> Line<'static> {
    let prefix = fence_header_prefix(lang);
    let header = if show_copy_icon {
        format!("{prefix} ⧉")
    } else {
        prefix
    };
    Line::from(Span::styled(header, Style::default().fg(theme.muted)))
}

pub(super) fn render_plain_fence_line(line: &str, theme: &ThemePalette) -> Line<'static> {
    Line::from(Span::styled(
        line.to_string(),
        Style::default().fg(theme.inline_code),
    ))
}

fn render_markdown_internal(
    markdown: &str,
    max_width: Option<usize>,
    theme: &ThemePalette,
    base_style: Style,
    allow_role_markers: bool,
) -> Vec<WrappableLine> {
    default_markdown_parser().render_document(
        markdown,
        max_width,
        theme,
        base_style,
        allow_role_markers,
        default_highlighter(),
        default_ansi_renderer(),
    )
}

pub(super) fn normalize_fence_tag(info: &str) -> &str {
    info.trim()
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | '{' | ';'))
        .next()
        .unwrap_or("")
}

pub(crate) fn parse_opening_fence(line: &str) -> Option<(char, usize, String)> {
    let trimmed_start = line.trim_start();
    let first = trimmed_start.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let fence_len = trimmed_start
        .bytes()
        .take_while(|&b| b == first as u8)
        .count();
    if fence_len < 3 {
        return None;
    }
    let info = trimmed_start[fence_len..].trim();
    if first == '`' && info.contains('`') {
        return None;
    }
    let lang = normalize_fence_tag(info).to_string();
    Some((first, fence_len, lang))
}

pub(crate) fn is_closing_fence_for(trimmed: &str, fence_char: char, min_len: usize) -> bool {
    let count = trimmed
        .bytes()
        .take_while(|&b| b == fence_char as u8)
        .count();
    count >= min_len && trimmed[count..].trim().is_empty()
}

pub(super) fn parse_shell_header_line(trimmed: &str) -> Option<(&str, i32)> {
    let rest = trimmed.strip_prefix("$ ")?;
    let inner = rest.strip_suffix(')')?;
    let (cmd, code_str) = inner.rsplit_once(" (exit ")?;
    if cmd.trim().is_empty() || code_str.starts_with('+') {
        return None;
    }
    let exit_code = code_str.parse::<i32>().ok()?;
    Some((cmd, exit_code))
}

pub(super) fn strip_heading_prefix(trimmed: &str) -> Option<&str> {
    let hash_count = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hash_count) {
        let rest = &trimmed[hash_count..];
        if let Some(content) = rest.strip_prefix(' ') {
            return Some(content.trim_start_matches(' '));
        }
    }
    None
}

pub(super) fn strip_blockquote_prefix(trimmed: &str) -> Option<&str> {
    if trimmed == ">" {
        Some("")
    } else {
        trimmed.strip_prefix("> ")
    }
}

pub(crate) fn is_horizontal_rule(trimmed: &str) -> bool {
    let mut marker: Option<char> = None;
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if ch == ' ' || ch == '\t' {
            continue;
        }
        if !matches!(ch, '-' | '*' | '_') {
            return false;
        }
        match marker {
            None => {
                marker = Some(ch);
                count = 1;
            }
            Some(m) if m == ch => count += 1,
            Some(_) => return false,
        }
    }
    count >= 3
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Modifier;

    #[test]
    fn test_render_markdown_renders_links_with_theme_accent_and_underline() {
        let palette = ThemePalette::from_preset(ThemePreset::TokyoNight);
        let md = "- Check [README.md](https://example.com/README.md)\n- Keep `[a](b)` and [array]";
        let lines = render_markdown_lines_with_width_and_theme(md, 80, &palette);
        let first_text: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        let second_text: String = lines[1].spans.iter().map(|s| s.content.as_ref()).collect();

        assert_eq!(first_text, "• Check README.md");
        assert!(!first_text.contains("https://"));
        let link_span = lines[0]
            .spans
            .iter()
            .find(|s| s.content == "README.md")
            .expect("themed link span missing");
        assert_eq!(link_span.style.fg, Some(palette.accent));
        assert!(link_span.style.add_modifier.contains(Modifier::UNDERLINED));

        assert_eq!(second_text, "• Keep [a](b) and [array]");
        let code_span = lines[1]
            .spans
            .iter()
            .find(|s| s.content == "[a](b)")
            .expect("backtick link literal span missing");
        assert_eq!(code_span.style.fg, Some(palette.inline_code));
    }

    struct StubHighlighter;

    impl CodeSyntaxHighlighter for StubHighlighter {
        fn supports_language(&self, _lang_tag: &str) -> bool {
            true
        }

        fn highlight_line_with_comment_color(
            &self,
            _lang: crate::syntax::Lang,
            line: &str,
            _in_block_comment: &mut bool,
            comment_color: Color,
        ) -> Line<'static> {
            Line::from(Span::styled(
                format!("hl:{line}"),
                Style::default().fg(comment_color),
            ))
        }

        fn highlight_block(
            &self,
            lang_tag: &str,
            code: &str,
            comment_color: Color,
        ) -> Vec<Line<'static>> {
            code.lines()
                .map(|l| {
                    Line::from(Span::styled(
                        format!("{lang_tag}>{l}"),
                        Style::default().fg(comment_color),
                    ))
                })
                .collect()
        }
    }

    struct StubAnsiRenderer;

    impl AnsiLineRenderer for StubAnsiRenderer {
        fn render_ansi_line(&self, line: &str, _active_style: &mut Style) -> Line<'static> {
            Line::from(Span::styled(
                format!("ansi>{line}"),
                Style::default().fg(Color::Green),
            ))
        }
    }

    #[test]
    fn test_markdown_document_parser_dispatches_to_injected_isp_ports() {
        let parser: &dyn MarkdownDocumentParser = default_markdown_parser();
        let palette = ThemePalette::from_preset(ThemePreset::Ansi);
        let md = "```rust\nlet a = 1;\n```\n\n```ansi\nraw\n```";
        let lines = parser.render_document(
            md,
            Some(80),
            &palette,
            Style::default(),
            true,
            &StubHighlighter,
            &StubAnsiRenderer,
        );
        let texts: Vec<String> = lines
            .iter()
            .map(|w| w.line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert_eq!(
            texts,
            vec!["╭─ rust ─ ⧉", "rust>let a = 1;", "╰───", "", "ansi>raw"]
        );
        assert_eq!(lines[1].line.spans[0].style.fg, Some(palette.code_comment));
        assert_eq!(lines[4].line.spans[0].style.fg, Some(Color::Green));
    }

    #[test]
    fn test_parse_opening_fence_normalizes_info_string_delimiters() {
        assert_eq!(parse_opening_fence("```"), Some(('`', 3, String::new())));
        assert_eq!(
            parse_opening_fence("```rust"),
            Some(('`', 3, "rust".into()))
        );
        assert_eq!(
            parse_opening_fence("  ```rust,no_run"),
            Some(('`', 3, "rust".into()))
        );
        assert_eq!(
            parse_opening_fence("```ts:src/app.ts"),
            Some(('`', 3, "ts".into()))
        );
        assert_eq!(
            parse_opening_fence("~~~python{hl=1}"),
            Some(('~', 3, "python".into()))
        );
        assert_eq!(
            parse_opening_fence("````java;meta extra"),
            Some(('`', 4, "java".into()))
        );
        assert_eq!(
            parse_opening_fence("```ansi"),
            Some(('`', 3, "ansi".into()))
        );
        assert_eq!(parse_opening_fence("```rust `bad`"), None);
    }

    #[test]
    fn test_fence_chrome_code_copy_and_blockquote_gutter_meta() {
        let palette = ThemePalette::from_preset(ThemePreset::TokyoNight);
        let md = "> quoted **line**\n\n- item\n  ```rust\n  let a = 1;\n  let b = 2;\n  ```\n\n```\nplain\n```";
        let tagged = render_markdown_tagged_with_width_and_theme(md, 80, &palette);
        let (lines, meta) = wrap_tagged_lines_with_meta(tagged, 80);

        let texts: Vec<String> = lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();

        let quote_idx = texts.iter().position(|t| t == "│ quoted line").unwrap();
        assert_eq!(meta[quote_idx].gutter_prefix_cols, 2);
        assert!(!meta[quote_idx].is_fence_chrome);

        let rust_hdr_idx = texts.iter().position(|t| t == "╭─ rust ─ ⧉").unwrap();
        assert!(meta[rust_hdr_idx].is_fence_chrome);
        assert_eq!(meta[rust_hdr_idx].code_copy_at(8), None);
        assert_eq!(
            meta[rust_hdr_idx].code_copy_at(9),
            Some("let a = 1;\nlet b = 2;")
        );
        assert_eq!(
            meta[rust_hdr_idx].code_copy_at(10),
            Some("let a = 1;\nlet b = 2;")
        );
        assert_eq!(meta[rust_hdr_idx].code_copy_at(11), None);

        let rust_ftr_idx = texts.iter().position(|t| t == "╰───").unwrap();
        assert!(meta[rust_ftr_idx].is_fence_chrome);
        assert_eq!(meta[rust_ftr_idx].code_copy, None);

        let plain_hdr_idx = texts.iter().position(|t| t == "╭─── ⧉").unwrap();
        assert!(meta[plain_hdr_idx].is_fence_chrome);
        assert_eq!(meta[plain_hdr_idx].code_copy_at(4), Some("plain"));
        assert_eq!(meta[plain_hdr_idx].code_copy_at(5), Some("plain"));
    }
}

#[cfg(test)]
mod tests_inline;
#[cfg(test)]
mod tests_links;
#[cfg(test)]
mod tests_wrap;
