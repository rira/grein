use crate::markdown::{
    char_display_width, find_closing_backtick_run, find_closing_single_star, find_closing_star_run,
    find_closing_tilde_run, is_closing_fence_for, next_grapheme_len, parse_opening_fence,
    str_display_width,
};
use crate::search::clamp_char_boundary;
use crate::syntax::{default_highlighter, SyntaxPalette};
use crate::theme::ThemePalette;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

pub(crate) struct ComposerVisualRow {
    pub stops: Vec<(usize, usize)>,
}

pub(crate) struct ComposerVisualLayout {
    pub lines: Vec<Line<'static>>,
    pub rows: Vec<ComposerVisualRow>,
    pub cursor_col: u16,
    pub cursor_row: u16,
}

fn style_inline_markdown(
    text: &str,
    styles: &mut [Style],
    base: Style,
    delim_color: Color,
    inline_code_color: Color,
    inline_code_bg: Color,
) {
    let delim_style = Style::default().fg(delim_color);
    let mut i = 0usize;
    while i < text.len() {
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        let next_i = i + ch.len_utf8();
        match ch {
            '\\' => {
                if let Some(escaped) = text[next_i..].chars().next() {
                    if matches!(escaped, '*' | '_' | '`' | '\\' | '|' | '~') {
                        i = next_i + escaped.len_utf8();
                        continue;
                    }
                }
                i = next_i;
            }
            '`' => {
                if let Some((open_len, close_start, next_pos)) = find_closing_backtick_run(text, i)
                {
                    if close_start > i + open_len {
                        let mut code_style = Style::default().fg(inline_code_color);
                        if inline_code_bg != Color::Reset {
                            code_style = code_style.bg(inline_code_bg);
                        }
                        styles[i..i + open_len].fill(delim_style);
                        styles[i + open_len..close_start].fill(code_style);
                        styles[close_start..next_pos].fill(delim_style);
                        i = next_pos;
                        continue;
                    }
                }
                let run = text[i..].bytes().take_while(|&b| b == b'`').count();
                i += run;
            }
            '*' => {
                if text[i..].starts_with("***") {
                    let rest = &text[i + 3..];
                    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                        if let Some(rel_end) = find_closing_star_run(rest, 3) {
                            let close_start = i + 3 + rel_end;
                            let close_end = close_start + 3;
                            let inner_base = base.add_modifier(Modifier::BOLD | Modifier::ITALIC);
                            styles[i..i + 3].fill(delim_style);
                            styles[i + 3..close_start].fill(inner_base);
                            style_inline_markdown(
                                &text[i + 3..close_start],
                                &mut styles[i + 3..close_start],
                                inner_base,
                                delim_color,
                                inline_code_color,
                                inline_code_bg,
                            );
                            styles[close_start..close_end].fill(delim_style);
                            i = close_end;
                            continue;
                        }
                    }
                }

                if text[i..].starts_with("**") {
                    let rest = &text[i + 2..];
                    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                        if let Some(rel_end) = find_closing_star_run(rest, 2) {
                            let close_start = i + 2 + rel_end;
                            let close_end = close_start + 2;
                            let inner_base = base.add_modifier(Modifier::BOLD);
                            styles[i..i + 2].fill(delim_style);
                            styles[i + 2..close_start].fill(inner_base);
                            style_inline_markdown(
                                &text[i + 2..close_start],
                                &mut styles[i + 2..close_start],
                                inner_base,
                                delim_color,
                                inline_code_color,
                                inline_code_bg,
                            );
                            styles[close_start..close_end].fill(delim_style);
                            i = close_end;
                            continue;
                        }
                    }
                    let star_run = text[i..].bytes().take_while(|&b| b == b'*').count();
                    i += star_run;
                    continue;
                }

                let rest = &text[next_i..];
                if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                    if let Some(rel_end) = find_closing_single_star(rest) {
                        let close_start = next_i + rel_end;
                        let close_end = close_start + 1;
                        let inner_base = base.add_modifier(Modifier::ITALIC);
                        styles[i..next_i].fill(delim_style);
                        styles[next_i..close_start].fill(inner_base);
                        style_inline_markdown(
                            &text[next_i..close_start],
                            &mut styles[next_i..close_start],
                            inner_base,
                            delim_color,
                            inline_code_color,
                            inline_code_bg,
                        );
                        styles[close_start..close_end].fill(delim_style);
                        i = close_end;
                        continue;
                    }
                }
                i = next_i;
            }
            '~' => {
                if text[i..].starts_with("~~") {
                    let rest = &text[i + 2..];
                    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
                        if let Some(rel_end) = find_closing_tilde_run(rest) {
                            let close_start = i + 2 + rel_end;
                            let close_end = close_start + 2;
                            let inner_base = base.add_modifier(Modifier::CROSSED_OUT);
                            styles[i..i + 2].fill(delim_style);
                            styles[i + 2..close_start].fill(inner_base);
                            style_inline_markdown(
                                &text[i + 2..close_start],
                                &mut styles[i + 2..close_start],
                                inner_base,
                                delim_color,
                                inline_code_color,
                                inline_code_bg,
                            );
                            styles[close_start..close_end].fill(delim_style);
                            i = close_end;
                            continue;
                        }
                    }
                    let tilde_run = text[i..].bytes().take_while(|&b| b == b'~').count();
                    i += tilde_run;
                    continue;
                }
                i = next_i;
            }
            _ => i = next_i,
        }
    }
}

fn apply_fenced_block_styles(
    input: &str,
    body_ranges: &[(usize, usize)],
    tag: &str,
    theme: &ThemePalette,
    syntax_palette: &SyntaxPalette,
    styles: &mut [Style],
) {
    if body_ranges.is_empty() {
        return;
    }
    let highlighter = default_highlighter();
    if tag.eq_ignore_ascii_case("ansi") || !highlighter.supports_language(tag) {
        let plain_fence_style = Style::default()
            .fg(theme.inline_code)
            .add_modifier(Modifier::DIM);
        for &(ls, le) in body_ranges {
            styles[ls..le].fill(plain_fence_style);
        }
        return;
    }

    let mut block_body = String::new();
    for (idx, &(ls, le)) in body_ranges.iter().enumerate() {
        if idx > 0 {
            block_body.push('\n');
        }
        let line = &input[ls..le];
        block_body.push_str(line.strip_suffix('\r').unwrap_or(line));
    }

    let text_fg = super::layout::theme_text_fg(theme);
    let highlighted = highlighter.highlight_block_with_palette(tag, &block_body, syntax_palette);
    for (&(ls, le), hl_line) in body_ranges.iter().zip(highlighted) {
        let line_len = le - ls;
        let mut offset = 0usize;
        for span in hl_line.spans {
            let span_len = span.content.len();
            let mut st = span.style;
            if st.fg.is_none() || st.fg == Some(Color::Reset) {
                if let Some(fg) = text_fg {
                    st.fg = Some(fg);
                }
            }
            let end = (offset + span_len).min(line_len);
            styles[ls + offset..ls + end].fill(st);
            offset = end;
        }
    }
}

struct ActiveComposerFence {
    fence_char: char,
    fence_len: usize,
    tag: String,
    body_ranges: Vec<(usize, usize)>,
}

fn style_leading_command(input: &str, styles: &mut [Style], theme: &ThemePalette) {
    let first_line = input.split('\n').next().unwrap_or("");
    if styles.len() < first_line.len() {
        return;
    }
    let Some(tok_start) = first_line.bytes().position(|b| b != b' ' && b != b'\t') else {
        return;
    };
    let tok_end = first_line[tok_start..]
        .char_indices()
        .find(|&(_, ch)| ch.is_whitespace())
        .map_or(first_line.len(), |(rel, _)| tok_start + rel);
    let tok = &first_line[tok_start..tok_end];

    let cmd_style = if let Some(rest) = tok.strip_prefix("/:") {
        (!rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '?')))
        .then(|| {
            Style::default()
                .fg(theme.accent_secondary)
                .add_modifier(Modifier::BOLD)
        })
    } else if let Some(rest) = tok.strip_prefix('/') {
        (!rest.is_empty()
            && !rest.contains('/')
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '?')))
        .then(|| {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        })
    } else if let Some(rest) = tok.strip_prefix('!') {
        (!rest.is_empty()).then(|| {
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD)
        })
    } else {
        None
    };

    if let Some(style) = cmd_style {
        styles[tok_start..tok_end].fill(style);
    }
}

pub(crate) fn style_composer_markdown(input: &str, theme: &ThemePalette) -> Vec<Style> {
    let base = Style::default().fg(theme.user_text);
    let syntax_palette = SyntaxPalette::from_theme(theme);
    let mut styles = vec![base; input.len()];
    let mut active_fence: Option<ActiveComposerFence> = None;
    let mut line_start = 0usize;

    for line in input.split('\n') {
        let line_end = line_start + line.len();
        let trimmed = line.trim();

        if let Some(ref mut fence) = active_fence {
            if is_closing_fence_for(trimmed, fence.fence_char, fence.fence_len) {
                styles[line_start..line_end].fill(Style::default().fg(theme.muted));
                if let Some(closed) = active_fence.take() {
                    apply_fenced_block_styles(
                        input,
                        &closed.body_ranges,
                        &closed.tag,
                        theme,
                        &syntax_palette,
                        &mut styles,
                    );
                }
            } else {
                fence.body_ranges.push((line_start, line_end));
            }
        } else if let Some((fence_char, fence_len, tag)) = parse_opening_fence(line) {
            styles[line_start..line_end].fill(Style::default().fg(theme.muted));
            active_fence = Some(ActiveComposerFence {
                fence_char,
                fence_len,
                tag,
                body_ranges: Vec::new(),
            });
        } else {
            style_inline_markdown(
                line,
                &mut styles[line_start..line_end],
                base,
                theme.muted,
                theme.inline_code,
                theme.inline_code_bg,
            );
            if line_start == 0 {
                style_leading_command(input, &mut styles, theme);
            }
        }

        line_start = line_end + 1;
    }

    if let Some(open) = active_fence {
        apply_fenced_block_styles(
            input,
            &open.body_ranges,
            &open.tag,
            theme,
            &syntax_palette,
            &mut styles,
        );
    }

    debug_assert_eq!(styles.len(), input.len());
    styles
}

fn push_styled_char(spans: &mut Vec<Span<'static>>, ch: char, style: Style) {
    if let Some(last) = spans.last_mut() {
        if last.style == style {
            last.content.to_mut().push(ch);
            return;
        }
    }
    spans.push(Span::styled(ch.to_string(), style));
}

fn push_styled_str(spans: &mut Vec<Span<'static>>, text: &str, style: Style) {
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

fn take_styled_line(spans: &mut Vec<Span<'static>>) -> Line<'static> {
    if spans.is_empty() {
        Line::raw("")
    } else {
        Line::from(std::mem::take(spans))
    }
}

pub(crate) fn layout_composer_visual_rows(
    input: &str,
    cursor_pos: usize,
    max_width: Option<usize>,
) -> ComposerVisualLayout {
    layout_composer_visual_rows_styled(input, cursor_pos, max_width, None)
}

pub(crate) fn layout_composer_visual_rows_styled(
    input: &str,
    cursor_pos: usize,
    max_width: Option<usize>,
    theme: Option<&ThemePalette>,
) -> ComposerVisualLayout {
    if max_width == Some(0) {
        return ComposerVisualLayout {
            lines: vec![Line::raw("")],
            rows: vec![ComposerVisualRow {
                stops: vec![(0, 0)],
            }],
            cursor_col: 0,
            cursor_row: 0,
        };
    }

    let byte_styles = theme.map(|t| style_composer_markdown(input, t));
    let cursor_byte = clamp_char_boundary(input, cursor_pos);
    let mut out_lines: Vec<Line<'static>> = Vec::new();
    let mut out_rows: Vec<ComposerVisualRow> = Vec::new();
    let mut cursor_col = 0usize;
    let mut cursor_row = 0usize;
    let mut cursor_set = false;
    let mut line_start = 0usize;

    for logical_line in input.split('\n') {
        let mut cur_spans: Vec<Span<'static>> = Vec::new();
        let mut cur_stops: Vec<(usize, usize)> = Vec::new();
        let mut cur_w = 0usize;
        let mut idx = 0usize;
        let bytes = logical_line.as_bytes();

        while idx < bytes.len() {
            let Some(ch) = logical_line[idx..].chars().next() else {
                break;
            };
            if ch.is_whitespace() {
                let byte_idx = line_start + idx;
                let cw = if ch == '\t' {
                    1
                } else {
                    char_display_width(ch)
                };
                if max_width.is_some_and(|w| cur_w > 0 && cur_w + cw > w) {
                    out_lines.push(take_styled_line(&mut cur_spans));
                    out_rows.push(ComposerVisualRow {
                        stops: std::mem::take(&mut cur_stops),
                    });
                    cur_w = 0;
                }
                cur_stops.push((byte_idx, cur_w));
                if byte_idx == cursor_byte && !cursor_set {
                    cursor_col = cur_w;
                    cursor_row = out_rows.len();
                    cursor_set = true;
                }
                let style = byte_styles
                    .as_ref()
                    .map_or_else(Style::default, |s| s[byte_idx]);
                push_styled_char(&mut cur_spans, if ch == '\t' { ' ' } else { ch }, style);
                cur_w += cw;
                idx += ch.len_utf8();
            } else {
                let word_start = idx;
                while idx < bytes.len() {
                    let Some(wch) = logical_line[idx..].chars().next() else {
                        break;
                    };
                    if wch.is_whitespace() {
                        break;
                    }
                    idx += wch.len_utf8();
                }
                let word = &logical_line[word_start..idx];
                let word_w = str_display_width(word);
                if max_width.is_some_and(|w| cur_w > 0 && cur_w + word_w > w && word_w <= w) {
                    out_lines.push(take_styled_line(&mut cur_spans));
                    out_rows.push(ComposerVisualRow {
                        stops: std::mem::take(&mut cur_stops),
                    });
                    cur_w = 0;
                }
                let mut rel_idx = 0usize;
                while rel_idx < word.len() {
                    let g_len = next_grapheme_len(&word[rel_idx..]);
                    let grapheme = &word[rel_idx..rel_idx + g_len];
                    let byte_idx = line_start + word_start + rel_idx;
                    let gw = str_display_width(grapheme);
                    if max_width.is_some_and(|w| cur_w > 0 && cur_w + gw > w) {
                        out_lines.push(take_styled_line(&mut cur_spans));
                        out_rows.push(ComposerVisualRow {
                            stops: std::mem::take(&mut cur_stops),
                        });
                        cur_w = 0;
                    }
                    cur_stops.push((byte_idx, cur_w));
                    if cursor_byte >= byte_idx && cursor_byte < byte_idx + g_len && !cursor_set {
                        cursor_col = cur_w;
                        cursor_row = out_rows.len();
                        cursor_set = true;
                    }
                    let style = byte_styles
                        .as_ref()
                        .map_or_else(Style::default, |s| s[byte_idx]);
                    push_styled_str(&mut cur_spans, grapheme, style);
                    cur_w += gw;
                    rel_idx += g_len;
                }
            }
        }

        let line_end = line_start + logical_line.len();
        if line_end == cursor_byte && !cursor_set {
            if max_width.is_some_and(|w| cur_w >= w) {
                out_lines.push(take_styled_line(&mut cur_spans));
                out_rows.push(ComposerVisualRow {
                    stops: std::mem::take(&mut cur_stops),
                });
                cur_w = 0;
            }
            cursor_col = cur_w;
            cursor_row = out_rows.len();
            cursor_set = true;
        }
        cur_stops.push((line_end, cur_w));
        out_lines.push(take_styled_line(&mut cur_spans));
        out_rows.push(ComposerVisualRow { stops: cur_stops });
        line_start = line_end + 1;
    }

    if out_rows.is_empty() {
        out_lines.push(Line::raw(""));
        out_rows.push(ComposerVisualRow {
            stops: vec![(0, 0)],
        });
    }

    ComposerVisualLayout {
        lines: out_lines,
        rows: out_rows,
        cursor_col: cursor_col.min(u16::MAX as usize) as u16,
        cursor_row: cursor_row.min(u16::MAX as usize) as u16,
    }
}
