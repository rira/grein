mod syntect_adapter;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::theme::ThemePalette;
use syntect_adapter::SyntectCodeHighlighter;

/// Semantic syntax-highlighting token palette derived from an active [`ThemePalette`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SyntaxPalette {
    pub keyword: Color,
    pub function: Color,
    pub type_name: Color,
    pub string: Color,
    pub number: Color,
    pub comment: Color,
    pub attribute: Color,
    pub operator: Color,
    pub diff_add: Color,
    pub diff_remove: Color,
    pub diff_hunk: Color,
    pub diff_meta: Color,
}

impl Default for SyntaxPalette {
    fn default() -> Self {
        Self {
            keyword: Color::Magenta,
            function: Color::Blue,
            type_name: Color::Cyan,
            string: Color::Green,
            number: Color::LightYellow,
            comment: Color::DarkGray,
            attribute: Color::LightBlue,
            operator: Color::Gray,
            diff_add: Color::Green,
            diff_remove: Color::Red,
            diff_hunk: Color::Cyan,
            diff_meta: Color::Yellow,
        }
    }
}

impl SyntaxPalette {
    /// Derives a contrast-safe syntax palette from `theme`, preserving crisp ANSI
    /// terminal defaults when `theme` uses transparent/reset terminal colors.
    pub fn from_theme(theme: &ThemePalette) -> Self {
        let is_ansi_terminal = theme.bg == Color::Reset
            && theme.panel_bg == Color::Reset
            && !matches!(theme.accent, Color::Rgb(..));
        if is_ansi_terminal {
            return Self {
                keyword: theme.accent_secondary,
                function: Color::Blue,
                type_name: theme.accent,
                string: theme.success,
                number: Color::LightYellow,
                comment: theme.code_comment,
                attribute: Color::LightBlue,
                operator: theme.muted,
                diff_add: theme.diff_add,
                diff_remove: theme.diff_del,
                diff_hunk: theme.diff_hunk,
                diff_meta: theme.warning,
            };
        }
        Self {
            keyword: theme.accent_secondary,
            function: theme.heading,
            type_name: theme.accent,
            string: theme.success,
            number: theme.warning,
            comment: theme.code_comment,
            attribute: pick_attribute_color(theme),
            operator: theme.muted,
            diff_add: theme.diff_add,
            diff_remove: theme.diff_del,
            diff_hunk: theme.diff_hunk,
            diff_meta: theme.warning,
        }
    }

    pub fn with_comment_color(mut self, comment: Color) -> Self {
        self.comment = comment;
        self
    }
}

fn color_to_rgb(color: Color) -> Option<(u8, u8, u8)> {
    const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];
    match color {
        Color::Rgb(r, g, b) => Some((r, g, b)),
        Color::Indexed(idx @ 16..=231) => {
            let n = idx - 16;
            Some((
                CUBE[(n / 36) as usize],
                CUBE[((n % 36) / 6) as usize],
                CUBE[(n % 6) as usize],
            ))
        }
        Color::Indexed(idx @ 232..=255) => {
            let v = 8 + 10 * (idx - 232);
            Some((v, v, v))
        }
        _ => None,
    }
}

fn rel_luminance((r, g, b): (u8, u8, u8)) -> f64 {
    let channel = |v: u8| {
        let x = f64::from(v) / 255.0;
        if x <= 0.03928 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
}

fn meets_aa_contrast(fg: Color, bg: Color) -> bool {
    let (Some(fg_rgb), Some(bg_rgb)) = (color_to_rgb(fg), color_to_rgb(bg)) else {
        return true;
    };
    let (la, lb) = (rel_luminance(fg_rgb), rel_luminance(bg_rgb));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05) >= 4.5
}

fn pick_attribute_color(theme: &ThemePalette) -> Color {
    let candidates = [
        theme.diff_hunk,
        theme.error,
        theme.user_accent,
        theme.dirty,
        theme.border_focused,
    ];
    let visible =
        |c: Color| c != theme.panel_bg && c != Color::Reset && meets_aa_contrast(c, theme.panel_bg);
    candidates
        .iter()
        .copied()
        .find(|&c| {
            visible(c)
                && c != theme.accent
                && c != theme.warning
                && c != theme.heading
                && c != theme.accent_secondary
                && c != theme.success
                && c != theme.muted
        })
        .or_else(|| {
            candidates
                .iter()
                .copied()
                .find(|&c| visible(c) && c != theme.accent && c != theme.warning)
        })
        .or_else(|| {
            candidates.iter().copied().find(|&c| {
                c != theme.panel_bg
                    && c != Color::Reset
                    && c != theme.accent
                    && c != theme.warning
            })
        })
        .or_else(|| {
            candidates
                .iter()
                .copied()
                .find(|&c| c != theme.panel_bg && c != Color::Reset && c != theme.accent)
        })
        .unwrap_or_else(|| {
            if theme.border_focused != theme.panel_bg && theme.border_focused != Color::Reset {
                theme.border_focused
            } else {
                theme.text
            }
        })
}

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

    /// Highlights a single source line using a full [`SyntaxPalette`].
    fn highlight_line_with_palette(
        &self,
        lang: Lang,
        line: &str,
        in_block_comment: &mut bool,
        palette: &SyntaxPalette,
    ) -> Line<'static> {
        self.highlight_line_with_comment_color(lang, line, in_block_comment, palette.comment)
    }

    /// Highlights an entire code block using a full [`SyntaxPalette`].
    fn highlight_block_with_palette(
        &self,
        lang_tag: &str,
        code: &str,
        palette: &SyntaxPalette,
    ) -> Vec<Line<'static>> {
        self.highlight_block(lang_tag, code, palette.comment)
    }

    /// Highlights an unclosed streaming code block using a full [`SyntaxPalette`].
    fn highlight_streaming_block_with_palette(
        &self,
        lang_tag: &str,
        code: &str,
        palette: &SyntaxPalette,
    ) -> Vec<Line<'static>> {
        self.highlight_block_with_palette(lang_tag, code, palette)
    }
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

pub(super) fn normalize_lang_tag(lang_tag: &str) -> String {
    let token = lang_tag
        .trim()
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | '{' | ';'))
        .next()
        .unwrap_or("");
    token.trim_start_matches('.').to_ascii_lowercase()
}

impl Lang {
    pub fn from_fence_tag(lang: &str) -> Self {
        let norm = normalize_lang_tag(lang);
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

pub(super) fn kw_style(color: Color) -> Style {
    Style::default()
        .fg(color)
        .add_modifier(Modifier::BOLD)
}

pub(super) fn type_style(color: Color) -> Style {
    Style::default().fg(color)
}

pub(super) fn string_style(color: Color) -> Style {
    Style::default().fg(color)
}

pub(super) fn number_style(color: Color) -> Style {
    Style::default().fg(color)
}

pub(super) fn comment_style(comment_color: Color) -> Style {
    Style::default()
        .fg(comment_color)
        .add_modifier(Modifier::ITALIC)
}

pub(super) fn attr_style(color: Color) -> Style {
    Style::default().fg(color)
}

pub(super) fn function_style(color: Color) -> Style {
    Style::default().fg(color)
}

pub(super) fn operator_style(color: Color) -> Style {
    Style::default().fg(color)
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

pub fn highlight_code_lines_with_palette(
    lang: &str,
    code: &str,
    palette: &SyntaxPalette,
) -> Vec<Line<'static>> {
    default_highlighter().highlight_block_with_palette(lang, code, palette)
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

pub fn highlight_code_line_with_palette(
    kind: Lang,
    line: &str,
    in_block_comment: &mut bool,
    palette: &SyntaxPalette,
) -> Line<'static> {
    default_highlighter().highlight_line_with_palette(kind, line, in_block_comment, palette)
}

#[cfg(test)]
mod tests;
