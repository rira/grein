use std::sync::OnceLock;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use syntect::easy::ScopeRegionIterator;
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};

use super::{
    attr_style, comment_style, kw_style, number_style, plain_style, push_span, string_style,
    type_style, CodeSyntaxHighlighter, Lang, SyntaxPalette,
};

static EXTRA_SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();

fn syntax_set() -> &'static SyntaxSet {
    EXTRA_SYNTAXES.get_or_init(two_face::syntax::extra_newlines)
}

pub(super) struct SyntectCodeHighlighter;

impl SyntectCodeHighlighter {
    fn resolve_syntax<'a>(ss: &'a SyntaxSet, lang_tag: &str) -> Option<&'a SyntaxReference> {
        let norm = lang_tag
            .trim()
            .split(|c: char| c.is_whitespace() || c == ',')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if norm.is_empty() || matches!(norm.as_str(), "markdown" | "md" | "text" | "txt" | "plain") {
            return None;
        }
        let token = match norm.as_str() {
            "rs" => "rs",
            "rust" => "rs",
            "tsx" => "tsx",
            "ts" | "typescript" => "ts",
            "jsx" => "jsx",
            "js" | "javascript" => "js",
            "py" | "python" => "py",
            "sh" | "bash" | "zsh" | "shell" => "sh",
            "json" | "jsonc" => "json",
            "toml" => "toml",
            "yaml" | "yml" => "yaml",
            "nix" => "nix",
            "sql" => "sql",
            "go" => "go",
            "c" => "c",
            "cpp" | "cc" | "cxx" | "c++" | "h" | "hpp" => "cpp",
            "diff" | "patch" => "diff",
            other => other,
        };
        ss.find_syntax_by_token(token)
            .or_else(|| ss.find_syntax_by_extension(token))
            .or_else(|| ss.find_syntax_by_name(token))
    }

    fn resolve_lang_syntax(ss: &SyntaxSet, lang: Lang) -> Option<&SyntaxReference> {
        let token = match lang {
            Lang::Rust => "rs",
            Lang::JsTs => "tsx",
            Lang::Python => "py",
            Lang::Shell => "sh",
            Lang::Json => "json",
            Lang::Toml => "toml",
            Lang::Yaml => "yaml",
            Lang::Nix => "nix",
            Lang::Sql => "sql",
            Lang::Go => "go",
            Lang::CFamily => "cpp",
            Lang::Diff => "diff",
            Lang::Plain => return None,
        };
        ss.find_syntax_by_token(token)
    }

    fn highlight_with_state(
        ss: &SyntaxSet,
        parse_state: &mut ParseState,
        scope_stack: &mut ScopeStack,
        line: &str,
        palette: &SyntaxPalette,
    ) -> Line<'static> {
        if line.is_empty() {
            let style = if has_scope_prefix(scope_stack, "comment") {
                comment_style(palette.comment)
            } else {
                plain_style()
            };
            return Line::from(Span::styled(String::new(), style));
        }

        let mut with_nl = String::with_capacity(line.len() + 1);
        with_nl.push_str(line);
        with_nl.push('\n');

        let ops = match parse_state.parse_line(&with_nl, ss) {
            Ok(ops) => ops,
            Err(_) => return Line::from(Span::styled(line.to_string(), plain_style())),
        };

        let mut spans = Vec::new();
        let mut emitted = 0usize;
        for (slice, op) in ScopeRegionIterator::new(&ops, &with_nl) {
            let _ = scope_stack.apply(op);
            if slice.is_empty() || emitted >= line.len() {
                continue;
            }
            let take = slice.len().min(line.len() - emitted);
            let text = &line[emitted..emitted + take];
            emitted += take;
            let style = map_scope_to_style(scope_stack, text, palette);
            push_mapped_slice(&mut spans, scope_stack, text, style, palette);
        }

        if emitted < line.len() {
            let text = &line[emitted..];
            let style = map_scope_to_style(scope_stack, text, palette);
            push_mapped_slice(&mut spans, scope_stack, text, style, palette);
        }

        if spans.is_empty() {
            Line::from(Span::styled(String::new(), plain_style()))
        } else {
            Line::from(spans)
        }
    }
}

impl CodeSyntaxHighlighter for SyntectCodeHighlighter {
    fn supports_language(&self, lang_tag: &str) -> bool {
        Self::resolve_syntax(syntax_set(), lang_tag).is_some()
    }

    fn highlight_line_with_comment_color(
        &self,
        lang: Lang,
        line: &str,
        in_block_comment: &mut bool,
        comment_color: ratatui::style::Color,
    ) -> Line<'static> {
        let palette = SyntaxPalette::default().with_comment_color(comment_color);
        self.highlight_line_with_palette(lang, line, in_block_comment, &palette)
    }

    fn highlight_block(
        &self,
        lang_tag: &str,
        code: &str,
        comment_color: ratatui::style::Color,
    ) -> Vec<Line<'static>> {
        let palette = SyntaxPalette::default().with_comment_color(comment_color);
        self.highlight_block_with_palette(lang_tag, code, &palette)
    }

    fn highlight_line_with_palette(
        &self,
        lang: Lang,
        line: &str,
        in_block_comment: &mut bool,
        palette: &SyntaxPalette,
    ) -> Line<'static> {
        if lang == Lang::Diff {
            return highlight_diff_line(line, palette);
        }
        let ss = syntax_set();
        let Some(syntax) = Self::resolve_lang_syntax(ss, lang) else {
            return Line::from(Span::styled(line.to_string(), plain_style()));
        };

        let mut parse_state = ParseState::new(syntax);
        let mut scope_stack = ScopeStack::new();

        if *in_block_comment && supports_block_comments(lang) {
            if line.is_empty() {
                return Line::from(Span::styled(String::new(), comment_style(palette.comment)));
            }
            if let Some(end_rel) = line.find("*/") {
                let end = end_rel + 2;
                let mut spans = Vec::new();
                push_span(&mut spans, &line[..end], comment_style(palette.comment));
                *in_block_comment = false;
                let rest = &line[end..];
                if !rest.is_empty() {
                    let rest_line = Self::highlight_with_state(
                        ss,
                        &mut parse_state,
                        &mut scope_stack,
                        rest,
                        palette,
                    );
                    for sp in rest_line.spans {
                        push_span(&mut spans, sp.content.as_ref(), sp.style);
                    }
                    *in_block_comment = has_scope_prefix(&scope_stack, "comment.block");
                }
                return Line::from(spans);
            }
            return Line::from(Span::styled(line.to_string(), comment_style(palette.comment)));
        }

        let rendered =
            Self::highlight_with_state(ss, &mut parse_state, &mut scope_stack, line, palette);
        if supports_block_comments(lang) {
            *in_block_comment = has_scope_prefix(&scope_stack, "comment.block");
        }
        rendered
    }

    fn highlight_block_with_palette(
        &self,
        lang_tag: &str,
        code: &str,
        palette: &SyntaxPalette,
    ) -> Vec<Line<'static>> {
        let lang = Lang::from_fence_tag(lang_tag);
        if lang == Lang::Diff {
            return code
                .lines()
                .map(|l| highlight_diff_line(l, palette))
                .collect();
        }
        let ss = syntax_set();
        let syntax = if lang == Lang::Plain {
            if matches!(
                lang_tag.trim().to_ascii_lowercase().as_str(),
                "" | "text" | "txt" | "plain" | "markdown" | "md"
            ) {
                None
            } else {
                Self::resolve_syntax(ss, lang_tag)
            }
        } else {
            Self::resolve_lang_syntax(ss, lang).or_else(|| Self::resolve_syntax(ss, lang_tag))
        };

        let Some(syntax) = syntax else {
            return code
                .lines()
                .map(|l| Line::from(Span::styled(l.to_string(), plain_style())))
                .collect();
        };

        let mut parse_state = ParseState::new(syntax);
        let mut scope_stack = ScopeStack::new();
        code.lines()
            .map(|line| {
                Self::highlight_with_state(
                    ss,
                    &mut parse_state,
                    &mut scope_stack,
                    line,
                    palette,
                )
            })
            .collect()
    }
}

fn supports_block_comments(lang: Lang) -> bool {
    matches!(
        lang,
        Lang::Rust | Lang::JsTs | Lang::Json | Lang::Nix | Lang::Sql | Lang::Go | Lang::CFamily
    )
}

fn highlight_diff_line(line: &str, palette: &SyntaxPalette) -> Line<'static> {
    let style = if line.starts_with("+++")
        || line.starts_with("---")
        || line.starts_with("diff --git")
        || line.starts_with("index ")
    {
        Style::default()
            .fg(palette.diff_meta)
            .add_modifier(Modifier::BOLD)
    } else if line.starts_with("@@") {
        Style::default()
            .fg(palette.diff_hunk)
            .add_modifier(Modifier::BOLD)
    } else if line.starts_with('+') {
        Style::default().fg(palette.diff_add)
    } else if line.starts_with('-') {
        Style::default().fg(palette.diff_remove)
    } else {
        plain_style()
    };
    Line::from(Span::styled(line.to_string(), style))
}

fn has_scope_prefix(stack: &ScopeStack, prefix: &str) -> bool {
    let target = Scope::new(prefix).ok();
    target.is_some_and(|t| stack.as_slice().iter().any(|s| t.is_prefix_of(*s)))
}

fn map_scope_to_style(stack: &ScopeStack, text: &str, palette: &SyntaxPalette) -> Style {
    if has_scope_prefix(stack, "comment") {
        return comment_style(palette.comment);
    }

    if has_scope_prefix(stack, "meta.attribute")
        || has_scope_prefix(stack, "meta.annotation")
        || has_scope_prefix(stack, "meta.decorator")
        || has_scope_prefix(stack, "entity.name.function.decorator")
        || has_scope_prefix(stack, "punctuation.definition.annotation")
        || has_scope_prefix(stack, "support.macro")
        || has_scope_prefix(stack, "entity.name.macro")
        || has_scope_prefix(stack, "meta.mapping.key")
        || has_scope_prefix(stack, "entity.name.tag")
        || has_scope_prefix(stack, "entity.name.section")
        || has_scope_prefix(stack, "meta.tag.table")
        || has_scope_prefix(stack, "punctuation.definition.table")
        || has_scope_prefix(stack, "support.type.property-name")
        || has_scope_prefix(stack, "keyword.control.import")
        || has_scope_prefix(stack, "keyword.control.directive")
    {
        return attr_style(palette.attribute);
    }

    if has_scope_prefix(stack, "string") {
        return string_style(palette.string);
    }

    if has_scope_prefix(stack, "constant.numeric") {
        return number_style(palette.number);
    }

    if has_scope_prefix(stack, "storage.type") {
        let word = text.trim();
        if matches!(
            word,
            "fn" | "let"
                | "struct"
                | "enum"
                | "trait"
                | "impl"
                | "mod"
                | "type"
                | "const"
                | "static"
                | "union"
                | "def"
                | "class"
                | "function"
                | "func"
                | "var"
                | "interface"
        ) {
            return kw_style(palette.keyword);
        }
        return type_style(palette.type_name);
    }

    if has_scope_prefix(stack, "support.type")
        || has_scope_prefix(stack, "entity.name.type")
        || has_scope_prefix(stack, "entity.name.class")
        || has_scope_prefix(stack, "entity.name.struct")
        || has_scope_prefix(stack, "entity.name.enum")
        || has_scope_prefix(stack, "entity.name.interface")
        || has_scope_prefix(stack, "support.class")
    {
        return type_style(palette.type_name);
    }

    if has_scope_prefix(stack, "storage.modifier.lifetime")
        || has_scope_prefix(stack, "entity.name.lifetime")
    {
        return plain_style();
    }

    if has_scope_prefix(stack, "keyword")
        || has_scope_prefix(stack, "storage.modifier")
        || has_scope_prefix(stack, "constant.language")
    {
        if has_scope_prefix(stack, "keyword.operator")
            && !matches!(text.trim(), "and" | "or" | "not" | "in" | "is" | "as")
        {
            return plain_style();
        }
        return kw_style(palette.keyword);
    }

    if has_scope_prefix(stack, "variable.other.member")
        && (has_scope_prefix(stack, "source.toml") || has_scope_prefix(stack, "source.yaml"))
    {
        return attr_style(palette.attribute);
    }

    plain_style()
}

fn push_mapped_slice(
    spans: &mut Vec<Span<'static>>,
    stack: &ScopeStack,
    text: &str,
    style: Style,
    palette: &SyntaxPalette,
) {
    if style == plain_style()
        && text.contains('\'')
        && has_scope_prefix(stack, "source.rust")
        && !has_scope_prefix(stack, "storage.modifier.lifetime")
        && !has_scope_prefix(stack, "entity.name.lifetime")
    {
        let mut i = 0usize;
        let mut plain_start = 0usize;
        while i < text.len() {
            let ch = text[i..].chars().next().unwrap();
            if ch == '\'' {
                if let Some(end) = rust_char_literal_end(text, i) {
                    push_span(spans, &text[plain_start..i], style);
                    push_span(spans, &text[i..end], string_style(palette.string));
                    i = end;
                    plain_start = i;
                    continue;
                }
            }
            i += ch.len_utf8();
        }
        push_span(spans, &text[plain_start..], style);
        return;
    }
    push_span(spans, text, style);
}

fn rust_char_literal_end(text: &str, start: usize) -> Option<usize> {
    let after_open = start + 1;
    let first = text.get(after_open..)?.chars().next()?;
    if first == '\n' || first == '\r' || first == '\'' {
        return None;
    }
    if first == '\\' {
        let mut i = after_open + 1;
        while i < text.len() {
            let ch = text[i..].chars().next()?;
            if ch == '\'' {
                return Some(i + 1);
            }
            if ch == '\n' || ch == '\r' {
                return None;
            }
            i += ch.len_utf8();
        }
        None
    } else {
        let close_idx = after_open + first.len_utf8();
        text.get(close_idx..)?.starts_with('\'').then_some(close_idx + 1)
    }
}
