mod ansi;
mod inline;
mod table;
mod table_meta;
mod wrap;

pub use ansi::render_ansi_text;
pub use inline::parse_inline_spans;
pub use table_meta::{TableCellMeta, TableRowMeta};
pub(crate) use wrap::char_display_width;
pub use wrap::{
    wrap_styled_line, wrap_styled_line_with_meta, wrap_styled_lines,
    wrap_styled_lines_plain_with_meta, wrap_styled_lines_with_meta, wrap_tagged_lines_with_meta,
    LineMeta, WrappableLine,
};

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::theme::{ThemePalette, ThemePreset};
use ansi::render_ansi_line;
pub(crate) use inline::{
    find_closing_backtick_run, find_closing_single_star, find_closing_star_run,
    find_closing_tilde_run, parse_inline_spans_with_theme_and_arrow,
};
use table::{render_table, try_parse_table};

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
    let text_base = if theme.text == Color::Reset {
        Style::default()
    } else {
        Style::default().fg(theme.text)
    };
    render_markdown_internal(markdown, Some(max_width), theme, text_base, true)
}

pub(crate) fn render_user_markdown_lines_with_width_and_theme(
    markdown: &str,
    max_width: Option<usize>,
    theme: &ThemePalette,
) -> Vec<Line<'static>> {
    render_markdown_internal(
        markdown,
        max_width,
        theme,
        Style::default().fg(theme.user_text),
        false,
    )
    .into_iter()
    .map(|w| w.line)
    .collect()
}

fn open_fence_header(lang: &str, theme: &ThemePalette) -> Line<'static> {
    let header = if lang.is_empty() {
        "╭───".to_string()
    } else {
        format!("╭─ {lang} ─")
    };
    Line::from(Span::styled(header, Style::default().fg(theme.muted)))
}

fn render_plain_fence_line(line: &str, theme: &ThemePalette) -> Line<'static> {
    let mut spans = vec![Span::styled("│ ", Style::default().fg(theme.muted))];
    if !line.is_empty() {
        spans.push(Span::styled(
            line.to_string(),
            Style::default().fg(theme.inline_code),
        ));
    }
    Line::from(spans)
}

#[derive(Debug, Clone)]
struct ActiveFence {
    fence_char: char,
    fence_len: usize,
    parsed_lang: crate::syntax::Lang,
    is_ansi: bool,
    in_block_comment: bool,
    ansi_style: Style,
}

fn push_plain(out: &mut Vec<WrappableLine>, line: Line<'static>) {
    out.push(WrappableLine {
        line,
        is_list_item: false,
        table_row: None,
    });
}

fn flush_pending_accent(
    out: &mut Vec<WrappableLine>,
    pending_assistant_accent: &mut bool,
    accent_style: Style,
) {
    if std::mem::take(pending_assistant_accent) {
        push_plain(out, Line::from(Span::styled("✦", accent_style)));
    }
}

fn push_with_pending_accent(
    out: &mut Vec<WrappableLine>,
    mut line: Line<'static>,
    is_list_item: bool,
    pending_assistant_accent: &mut bool,
    accent_style: Style,
) {
    if std::mem::take(pending_assistant_accent) {
        let mut spans = Vec::with_capacity(line.spans.len() + 1);
        spans.push(Span::styled("✦ ", accent_style));
        spans.extend(line.spans);
        line.spans = spans;
    }
    out.push(WrappableLine {
        line,
        is_list_item,
        table_row: None,
    });
}

fn render_markdown_internal(
    markdown: &str,
    max_width: Option<usize>,
    theme: &ThemePalette,
    base_style: Style,
    allow_role_markers: bool,
) -> Vec<WrappableLine> {
    let raw_lines: Vec<&str> = markdown.lines().collect();
    let mut out = Vec::new();
    let mut active_fence: Option<ActiveFence> = None;
    let mut in_user_block = false;
    let mut pending_assistant_accent = false;
    let accent_style = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let arrow_color = Some(theme.accent_secondary);
    let mut idx = 0usize;

    while idx < raw_lines.len() {
        let line = raw_lines[idx];
        let trimmed = line.trim();

        if let Some(ref mut fence) = active_fence {
            if is_closing_fence_for(trimmed, fence.fence_char, fence.fence_len) {
                if !fence.is_ansi {
                    push_plain(
                        &mut out,
                        Line::from(Span::styled(
                            "╰───".to_string(),
                            Style::default().fg(theme.muted),
                        )),
                    );
                }
                active_fence = None;
            } else if fence.is_ansi {
                push_plain(&mut out, render_ansi_line(line, &mut fence.ansi_style));
            } else if fence.parsed_lang == crate::syntax::Lang::Plain {
                push_plain(&mut out, render_plain_fence_line(line, theme));
            } else {
                let mut code_line = crate::syntax::highlight_code_line_with_comment_color(
                    fence.parsed_lang,
                    line,
                    &mut fence.in_block_comment,
                    theme.code_comment,
                );
                if let Some(base_fg) = base_style.fg {
                    for span in &mut code_line.spans {
                        if span.style.fg == Some(Color::Reset) {
                            span.style.fg = Some(base_fg);
                        }
                    }
                }
                push_plain(&mut out, code_line);
            }
            idx += 1;
            continue;
        }

        if let Some((fence_char, fence_len, lang)) = parse_opening_fence(line) {
            flush_pending_accent(&mut out, &mut pending_assistant_accent, accent_style);
            let is_ansi = lang.eq_ignore_ascii_case("ansi");
            if !is_ansi {
                push_plain(&mut out, open_fence_header(&lang, theme));
            }
            active_fence = Some(ActiveFence {
                fence_char,
                fence_len,
                parsed_lang: crate::syntax::Lang::from_fence_tag(&lang),
                is_ansi,
                in_block_comment: false,
                ansi_style: Style::default(),
            });
            idx += 1;
            continue;
        }

        if allow_role_markers {
            if let Some(user_prompt) = trimmed
                .strip_prefix("# User: ")
                .or_else(|| (trimmed == "# User:").then_some(""))
            {
                flush_pending_accent(&mut out, &mut pending_assistant_accent, accent_style);
                in_user_block = true;
                let user_text_style = Style::default().fg(theme.user_text);
                let user_accent_style = Style::default()
                    .fg(theme.user_accent)
                    .add_modifier(Modifier::BOLD);
                if let Some((fence_char, fence_len, lang)) = parse_opening_fence(user_prompt) {
                    push_plain(&mut out, Line::from(Span::styled("❯", user_accent_style)));
                    let is_ansi = lang.eq_ignore_ascii_case("ansi");
                    if !is_ansi {
                        push_plain(&mut out, open_fence_header(&lang, theme));
                    }
                    active_fence = Some(ActiveFence {
                        fence_char,
                        fence_len,
                        parsed_lang: crate::syntax::Lang::from_fence_tag(&lang),
                        is_ansi,
                        in_block_comment: false,
                        ansi_style: Style::default(),
                    });
                } else if user_prompt.is_empty()
                    && raw_lines
                        .get(idx + 1)
                        .and_then(|next| parse_opening_fence(next))
                        .is_some()
                {
                    push_plain(&mut out, Line::from(Span::styled("❯", user_accent_style)));
                } else {
                    let mut spans = vec![Span::styled("❯ ", user_accent_style)];
                    if !user_prompt.is_empty() {
                        spans.extend(parse_inline_spans_with_theme_and_arrow(
                            user_prompt,
                            user_text_style,
                            theme.inline_code,
                            theme.accent,
                            arrow_color,
                        ));
                    }
                    push_plain(&mut out, Line::from(spans));
                }
                idx += 1;
                continue;
            }

            if trimmed == "## Assistant" || trimmed == "## Agent (agy)" {
                in_user_block = false;
                flush_pending_accent(&mut out, &mut pending_assistant_accent, accent_style);
                pending_assistant_accent = true;
                idx += 1;
                continue;
            }

            if in_user_block {
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    in_user_block = false;
                } else {
                    let user_text_style = Style::default().fg(theme.user_text);
                    let mut spans = vec![Span::styled("  ", user_text_style)];
                    spans.extend(parse_inline_spans_with_theme_and_arrow(
                        line,
                        user_text_style,
                        theme.inline_code,
                        theme.accent,
                        arrow_color,
                    ));
                    push_plain(&mut out, Line::from(spans));
                    idx += 1;
                    continue;
                }
            }
        }

        if pending_assistant_accent && trimmed.is_empty() {
            idx += 1;
            continue;
        }

        if idx + 1 < raw_lines.len() {
            if let Some((table, next_idx)) = try_parse_table(&raw_lines, idx) {
                flush_pending_accent(&mut out, &mut pending_assistant_accent, accent_style);
                out.extend(render_table(&table, max_width, theme, base_style));
                idx = next_idx;
                continue;
            }
        }

        if let Some((cmd, exit_code)) = parse_shell_header_line(trimmed) {
            let exit_color = if exit_code == 0 {
                theme.success
            } else {
                theme.error
            };
            let rendered_line = Line::from(vec![
                Span::styled(
                    format!("$ {cmd} "),
                    base_style.add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("(exit {exit_code})"),
                    Style::default().fg(exit_color),
                ),
            ]);
            push_with_pending_accent(
                &mut out,
                rendered_line,
                false,
                &mut pending_assistant_accent,
                accent_style,
            );
        } else if let Some(heading_text) = strip_heading_prefix(trimmed) {
            let heading_style = Style::default()
                .fg(theme.heading)
                .add_modifier(Modifier::BOLD);
            let spans = parse_inline_spans_with_theme_and_arrow(
                heading_text,
                heading_style,
                theme.inline_code,
                theme.accent,
                arrow_color,
            );
            let rendered_line = Line::from(if spans.is_empty() {
                vec![Span::styled(String::new(), heading_style)]
            } else {
                spans
            });
            push_with_pending_accent(
                &mut out,
                rendered_line,
                false,
                &mut pending_assistant_accent,
                accent_style,
            );
        } else if is_horizontal_rule(trimmed) {
            flush_pending_accent(&mut out, &mut pending_assistant_accent, accent_style);
            let rule_len = match max_width {
                Some(w) => w.clamp(3, 60),
                None => 32,
            };
            push_plain(
                &mut out,
                Line::from(Span::styled(
                    "─".repeat(rule_len),
                    Style::default().fg(theme.table_border),
                )),
            );
        } else if let Some(quote) = strip_blockquote_prefix(trimmed) {
            let quote_base = Style::default()
                .fg(theme.muted)
                .add_modifier(Modifier::ITALIC);
            let mut spans = vec![Span::styled("│ ", Style::default().fg(theme.muted))];
            spans.extend(parse_inline_spans_with_theme_and_arrow(
                quote,
                quote_base,
                theme.inline_code,
                theme.accent,
                arrow_color,
            ));
            push_with_pending_accent(
                &mut out,
                Line::from(spans),
                false,
                &mut pending_assistant_accent,
                accent_style,
            );
        } else if let Some((indent, marker, item)) = split_list_prefix(line) {
            let mut spans = vec![Span::styled(
                format!("{indent}{marker}"),
                Style::default().fg(theme.accent_secondary),
            )];
            spans.extend(parse_inline_spans_with_theme_and_arrow(
                item,
                base_style,
                theme.inline_code,
                theme.accent,
                arrow_color,
            ));
            push_with_pending_accent(
                &mut out,
                Line::from(spans),
                true,
                &mut pending_assistant_accent,
                accent_style,
            );
        } else if trimmed.is_empty() {
            push_plain(&mut out, Line::raw(""));
        } else {
            push_with_pending_accent(
                &mut out,
                Line::from(parse_inline_spans_with_theme_and_arrow(
                    line,
                    base_style,
                    theme.inline_code,
                    theme.accent,
                    arrow_color,
                )),
                false,
                &mut pending_assistant_accent,
                accent_style,
            );
        }

        idx += 1;
    }

    flush_pending_accent(&mut out, &mut pending_assistant_accent, accent_style);

    if out.is_empty() && !markdown.is_empty() {
        push_plain(
            &mut out,
            Line::from(Span::styled(markdown.to_string(), base_style)),
        );
    }
    out
}

pub(crate) fn parse_opening_fence(line: &str) -> Option<(char, usize, String)> {
    let trimmed_start = line.trim_start();
    let first = trimmed_start.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let fence_len = trimmed_start.bytes().take_while(|&b| b == first as u8).count();
    if fence_len < 3 {
        return None;
    }
    let info = trimmed_start[fence_len..].trim();
    if first == '`' && info.contains('`') {
        return None;
    }
    let lang = info.split_whitespace().next().unwrap_or("").to_string();
    Some((first, fence_len, lang))
}

pub(crate) fn is_closing_fence_for(trimmed: &str, fence_char: char, min_len: usize) -> bool {
    let count = trimmed.bytes().take_while(|&b| b == fence_char as u8).count();
    count >= min_len && trimmed[count..].trim().is_empty()
}

fn parse_shell_header_line(trimmed: &str) -> Option<(&str, i32)> {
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

fn split_list_prefix(line: &str) -> Option<(String, &str, &str)> {
    let indent_len = line.len() - line.trim_start().len();
    let indent = line[..indent_len].replace('\t', "  ");
    let rest = &line[indent_len..];
    if let Some(body) = rest.strip_prefix("- ").or_else(|| rest.strip_prefix("* ")) {
        return Some((indent, "• ", body));
    }
    let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if (1..=9).contains(&digits_len) {
        if let Some(body) = rest[digits_len..].strip_prefix(". ") {
            return Some((indent, &rest[..digits_len + 2], body));
        }
    }
    None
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

    #[test]
    fn test_render_markdown_renders_links_with_theme_accent_and_underline() {
        let palette = ThemePalette::from_preset(ThemePreset::TokyoNight);
        let md = "- Check [README.md](file:///home/richard/projects/grein/README.md)\n- Keep `[a](b)` and [array]";
        let lines = render_markdown_lines_with_width_and_theme(md, 80, &palette);
        let first_text: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        let second_text: String = lines[1].spans.iter().map(|s| s.content.as_ref()).collect();

        assert_eq!(first_text, "• Check README.md");
        assert!(!first_text.contains("file://"));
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
}
