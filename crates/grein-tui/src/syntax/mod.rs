mod syntect_adapter;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use syntect_adapter::SyntectCodeHighlighter;

/// Narrow outbound port for syntax-highlighting source code lines and blocks.
pub trait CodeSyntaxHighlighter: Send + Sync {
    /// Returns `true` when the given fence language tag maps to a known syntax grammar.
    fn supports_language(&self, lang_tag: &str) -> bool;

    /// Highlights a single source line while tracking multi-line block comment state.
    fn highlight_line_with_comment_color(
        &self,
        lang: Lang,
        line: &str,
        in_block_comment: &mut bool,
        comment_color: Color,
    ) -> Line<'static>;

    /// Highlights an entire code block using stateful multi-line parsing.
    fn highlight_block(
        &self,
        lang_tag: &str,
        code: &str,
        comment_color: Color,
    ) -> Vec<Line<'static>>;
}

static DEFAULT_HIGHLIGHTER: SyntectCodeHighlighter = SyntectCodeHighlighter;

/// Returns the default `CodeSyntaxHighlighter` implementation.
pub fn default_highlighter() -> &'static dyn CodeSyntaxHighlighter {
    &DEFAULT_HIGHLIGHTER
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Rust,
    JsTs,
    Python,
    Shell,
    Json,
    Toml,
    Yaml,
    Nix,
    Sql,
    Go,
    CFamily,
    Diff,
    Plain,
}

impl Lang {
    pub fn from_fence_tag(lang: &str) -> Self {
        let norm = lang
            .trim()
            .split(|c: char| c.is_whitespace() || c == ',')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match norm.as_str() {
            "rust" | "rs" => Self::Rust,
            "ts" | "tsx" | "js" | "jsx" | "typescript" | "javascript" => Self::JsTs,
            "py" | "python" => Self::Python,
            "sh" | "bash" | "zsh" | "shell" => Self::Shell,
            "json" | "jsonc" => Self::Json,
            "toml" => Self::Toml,
            "yaml" | "yml" => Self::Yaml,
            "nix" => Self::Nix,
            "sql" => Self::Sql,
            "go" => Self::Go,
            "c" | "cpp" | "cc" | "cxx" | "c++" | "h" | "hpp" => Self::CFamily,
            "diff" | "patch" => Self::Diff,
            _ => Self::Plain,
        }
    }
}

pub(super) fn kw_style() -> Style {
    Style::default()
        .fg(Color::Magenta)
        .add_modifier(Modifier::BOLD)
}

pub(super) fn type_style() -> Style {
    Style::default().fg(Color::Cyan)
}

pub(super) fn string_style() -> Style {
    Style::default().fg(Color::Green)
}

pub(super) fn number_style() -> Style {
    Style::default().fg(Color::LightYellow)
}

pub(super) fn comment_style(comment_color: Color) -> Style {
    Style::default()
        .fg(comment_color)
        .add_modifier(Modifier::ITALIC)
}

pub(super) fn attr_style() -> Style {
    Style::default().fg(Color::LightBlue)
}

pub(super) fn plain_style() -> Style {
    Style::default().fg(Color::Reset)
}

pub(super) fn push_span(spans: &mut Vec<Span<'static>>, text: &str, style: Style) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut() {
        if last.style == style {
            last.content.to_mut().push_str(text);
            return;
        }
    }
    spans.push(Span::styled(text.to_string(), style));
}

pub fn safe_fence_for(content: &str) -> String {
    let mut max_run = 0usize;
    let mut cur_run = 0usize;
    for b in content.bytes() {
        if b == b'`' {
            cur_run += 1;
            if cur_run > max_run {
                max_run = cur_run;
            }
        } else {
            cur_run = 0;
        }
    }
    "`".repeat(max_run.max(2) + 1)
}

pub fn highlight_code_lines(lang: &str, code: &str) -> Vec<Line<'static>> {
    default_highlighter().highlight_block(lang, code, Color::DarkGray)
}

pub fn highlight_code_line(
    lang: &str,
    line: &str,
    in_block_comment: &mut bool,
) -> Line<'static> {
    highlight_code_line_with_comment_color(
        Lang::from_fence_tag(lang),
        line,
        in_block_comment,
        Color::DarkGray,
    )
}

pub fn highlight_code_line_with_comment_color(
    kind: Lang,
    line: &str,
    in_block_comment: &mut bool,
    comment_color: Color,
) -> Line<'static> {
    default_highlighter().highlight_line_with_comment_color(
        kind,
        line,
        in_block_comment,
        comment_color,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct CustomTagHighlighter;

    impl CodeSyntaxHighlighter for CustomTagHighlighter {
        fn supports_language(&self, lang_tag: &str) -> bool {
            lang_tag == "custom"
        }

        fn highlight_line_with_comment_color(
            &self,
            _lang: Lang,
            line: &str,
            _in_block_comment: &mut bool,
            comment_color: Color,
        ) -> Line<'static> {
            Line::from(Span::styled(
                format!("custom:{line}"),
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
                        format!("{lang_tag}:{l}"),
                        Style::default().fg(comment_color),
                    ))
                })
                .collect()
        }
    }

    #[test]
    fn test_code_syntax_highlighter_isp_contract_and_two_face_languages() {
        let custom: &dyn CodeSyntaxHighlighter = &CustomTagHighlighter;
        assert!(custom.supports_language("custom"));
        let custom_lines = custom.highlight_block("custom", "a\nb", Color::Cyan);
        assert_eq!(custom_lines.len(), 2);
        assert_eq!(custom_lines[0].spans[0].content, "custom:a");
        assert_eq!(custom_lines[0].spans[0].style.fg, Some(Color::Cyan));

        let hl: &dyn CodeSyntaxHighlighter = default_highlighter();
        for tag in ["rust", "nix", "ts", "tsx", "toml", "bash", "json", "yaml", "diff"] {
            assert!(hl.supports_language(tag), "expected support for {tag}");
        }
        for plain in ["", "text", "markdown"] {
            assert!(!hl.supports_language(plain), "expected plain for {plain:?}");
        }

        let nix = hl.highlight_block(
            "nix",
            "{ pkgs ? import <nixpkgs> {} }:\nlet x = \"ok\"; in with pkgs; [ hello ]",
            Color::DarkGray,
        );
        assert_eq!(nix.len(), 2);
        assert!(nix[1].spans.iter().any(|s| s.content == "let" && s.style.fg == Some(Color::Magenta)));
        assert!(nix[1].spans.iter().any(|s| s.content == "with" && s.style.fg == Some(Color::Magenta)));
        assert!(nix[1].spans.iter().any(|s| s.content == "\"ok\"" && s.style.fg == Some(Color::Green)));
    }
}
