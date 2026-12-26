use crate::markdown::{
    char_display_width, find_closing_backtick_run, find_closing_single_star,
    find_closing_star_run, find_closing_tilde_run, is_closing_fence_for, next_grapheme_len,
    parse_opening_fence, str_display_width,
};
use crate::search::clamp_char_boundary;
use crate::syntax::{default_highlighter, SyntaxPalette};
use crate::theme::ThemePalette;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::Frame;

pub(crate) const COMPOSER_PROMPT_GUTTER_WIDTH: u16 = 2;
const COMPOSER_PROMPT_GLYPH: &str = "ᛇ ";

pub(crate) fn composer_gutter_width(inner_width: u16) -> u16 {
    if inner_width < 4 {
        0
    } else {
        COMPOSER_PROMPT_GUTTER_WIDTH
    }
}

pub(crate) fn composer_text_width(composer_area_width: u16) -> u16 {
    let inner_width = composer_area_width.saturating_sub(2);
    inner_width.saturating_sub(composer_gutter_width(inner_width))
}

pub(super) fn render_composer_prompt_gutter(
    f: &mut Frame,
    area: Rect,
    focused: bool,
    theme: &ThemePalette,
) {
    if area.width < COMPOSER_PROMPT_GUTTER_WIDTH || area.height == 0 {
        return;
    }
    let mut style = if focused {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.muted)
    };
    if theme.panel_bg != Color::Reset {
        style = style.bg(theme.panel_bg);
    }
    f.render_widget(
        ratatui::widgets::Paragraph::new(Line::from(Span::styled(COMPOSER_PROMPT_GLYPH, style))),
        Rect::new(area.x, area.y, COMPOSER_PROMPT_GUTTER_WIDTH, 1),
    );
}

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
        let Some(ch) = text[i..].chars().next() else { break; };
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
                if let Some((open_len, close_start, next_pos)) =
                    find_closing_backtick_run(text, i)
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
        .then(|| Style::default().fg(theme.accent).add_modifier(Modifier::BOLD))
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
            rows: vec![ComposerVisualRow { stops: vec![(0, 0)] }],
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
            let Some(ch) = logical_line[idx..].chars().next() else { break; };
            if ch.is_whitespace() {
                let byte_idx = line_start + idx;
                let cw = if ch == '\t' { 1 } else { char_display_width(ch) };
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
                    let Some(wch) = logical_line[idx..].chars().next() else { break; };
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
        out_rows.push(ComposerVisualRow { stops: vec![(0, 0)] });
    }

    ComposerVisualLayout {
        lines: out_lines,
        rows: out_rows,
        cursor_col: cursor_col.min(u16::MAX as usize) as u16,
        cursor_row: cursor_row.min(u16::MAX as usize) as u16,
    }
}

pub(super) fn clip_to_display_width(text: &str, max_width: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            break;
        }
        let cw = char_display_width(ch);
        if used + cw > max_width {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out
}

pub(super) fn render_composer_ghost_suffix(
    f: &mut Frame,
    inner_area: Rect,
    cursor_col: u16,
    visible_row: u16,
    ghost: &str,
    theme: &ThemePalette,
) {
    if inner_area.width == 0
        || inner_area.height == 0
        || cursor_col >= inner_area.width
        || visible_row >= inner_area.height
    {
        return;
    }
    let remaining = (inner_area.width - cursor_col) as usize;
    let clipped = clip_to_display_width(ghost, remaining);
    if clipped.is_empty() {
        return;
    }
    let mut style = Style::default()
        .fg(theme.ghost_text)
        .add_modifier(Modifier::ITALIC);
    if theme.panel_bg != Color::Reset {
        style = style.bg(theme.panel_bg);
    }
    let x = inner_area.x + cursor_col;
    let y = inner_area.y + visible_row;
    f.buffer_mut().set_stringn(x, y, &clipped, remaining, style);
}

pub(crate) fn short_image_mime_label(mime_type: &str) -> String {
    let lower = mime_type.trim().to_ascii_lowercase();
    match lower.as_str() {
        "image/png" => "PNG".to_string(),
        "image/jpeg" | "image/jpg" => "JPEG".to_string(),
        "image/webp" => "WEBP".to_string(),
        "image/gif" => "GIF".to_string(),
        _ => lower
            .strip_prefix("image/")
            .unwrap_or(&lower)
            .split(['+', ';'])
            .next()
            .unwrap_or("IMG")
            .trim()
            .to_ascii_uppercase(),
    }
}

pub(crate) fn attachment_decoded_size_kb(att: &grein_core::ImageAttachment) -> usize {
    let raw = att
        .data_base64
        .split_once(";base64,")
        .map_or(att.data_base64.as_str(), |(_, b)| b)
        .trim();
    if raw.is_empty() {
        return 0;
    }
    let padding = raw.bytes().rev().take(2).filter(|&b| b == b'=').count();
    let decoded = (raw.len() * 3 / 4).saturating_sub(padding);
    if decoded == 0 {
        0
    } else {
        decoded.div_ceil(1024).max(1)
    }
}

pub(crate) fn format_attachment_chip(
    index_one_based: usize,
    att: &grein_core::ImageAttachment,
) -> String {
    let mime = short_image_mime_label(&att.mime_type);
    let kb = attachment_decoded_size_kb(att);
    format!("[img {index_one_based} · {mime} · {kb}KB]")
}

pub(crate) fn build_attachment_chips_line(
    attachments: &[grein_core::ImageAttachment],
    max_width: usize,
    theme: &ThemePalette,
) -> Option<Line<'static>> {
    if attachments.is_empty() || max_width == 0 {
        return None;
    }
    let mut chip_style = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    if theme.selection_bg != Color::Reset {
        chip_style = chip_style.bg(theme.selection_bg);
    }
    let sep_style = if theme.panel_bg != Color::Reset {
        Style::default().fg(theme.muted).bg(theme.panel_bg)
    } else {
        Style::default().fg(theme.muted)
    };

    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    let total = attachments.len();

    for (idx, att) in attachments.iter().enumerate() {
        let chip = format_attachment_chip(idx + 1, att);
        let chip_w: usize = chip.chars().map(char_display_width).sum();
        let sep_w = usize::from(!spans.is_empty()) * 2;
        if used + sep_w + chip_w <= max_width {
            if !spans.is_empty() {
                spans.push(Span::styled("  ", sep_style));
                used += 2;
            }
            spans.push(Span::styled(chip, chip_style));
            used += chip_w;
        } else {
            let remaining = total - idx;
            let overflow = format!("+{remaining}");
            let overflow_w: usize = overflow.chars().map(char_display_width).sum();
            let overflow_sep = usize::from(!spans.is_empty());
            if used + overflow_sep + overflow_w <= max_width {
                if !spans.is_empty() {
                    spans.push(Span::styled(" ", sep_style));
                }
                spans.push(Span::styled(overflow, sep_style));
            } else if spans.is_empty() {
                let clipped = clip_to_display_width(&chip, max_width);
                if !clipped.is_empty() {
                    spans.push(Span::styled(clipped, chip_style));
                }
            }
            break;
        }
    }

    (!spans.is_empty()).then(|| Line::from(spans))
}

pub(crate) fn render_composer_attachment_chips(
    f: &mut Frame,
    inner_area: Rect,
    attachments: &[grein_core::ImageAttachment],
    theme: &ThemePalette,
) -> u16 {
    if inner_area.width == 0 || inner_area.height == 0 || attachments.is_empty() {
        return 0;
    }
    let Some(line) = build_attachment_chips_line(attachments, inner_area.width as usize, theme)
    else {
        return 0;
    };
    let row_area = Rect::new(inner_area.x, inner_area.y, inner_area.width, 1);
    f.render_widget(ratatui::widgets::Paragraph::new(line), row_area);
    1
}

pub(super) struct ComposerPaneRenderOutput {
    pub(super) scroll_y: u16,
    pub(super) inner: Option<Rect>,
    pub(super) popup_area: Option<Rect>,
}

pub(super) fn render_composer_pane(
    f: &mut Frame,
    composer_area: Rect,
    state: &crate::app::AppState,
    theme: &ThemePalette,
    thread_id: &str,
    composer_focused: bool,
    composer_layout: ComposerVisualLayout,
) -> ComposerPaneRenderOutput {
    let visual_line_count = composer_layout.lines.len().max(1) as u16;
    let composer_inner_width = composer_area.width.saturating_sub(2);
    let active_completion = state.composer.composer_completion.as_ref().filter(|ac| {
        composer_focused
            && !state.has_active_modal()
            && !state.is_control_tower_visible()
            && !state.interaction.transcript_search.editing
            && !state.worktree_panel.worktree_autocomplete_open
            && state.composer.composer_autocomplete_enabled
            && ac.active().is_some()
    });
    let active_ghost = active_completion
        .and_then(|ac| ac.active())
        .map(|s| s.insert_suffix.as_str());
    let mut composer_block = super::layout::rounded_block(theme, composer_focused);
    let completion_hint = active_completion.map(|ac| {
        let counter = format!("{}/{}", ac.selected_idx + 1, ac.matches.len());
        let accept_key = state.ui_prefs.keymap.display_for(crate::keymap::BindableAction::AcceptCompletion);
        if composer_inner_width >= 34 { format!(" {accept_key} accept · {counter} ") } else { format!(" {counter} ") }
    });
    let is_editing_queued = state
        .composer
        .editing_queued
        .as_ref()
        .is_some_and(|e| e.thread_id == thread_id);
    let visible_completion_hint = completion_hint
        .as_deref()
        .filter(|h| composer_inner_width as usize >= str_display_width(h));
    if let Some(edit) = state.composer.editing_queued.as_ref().filter(|e| e.thread_id == thread_id) {
        let pos = state.thread_store.thread_queued_turns.get(thread_id)
            .and_then(|q| q.iter().position(|i| i.queue_id == edit.queue_id)).map_or(1, |i| i + 1);
        let full = format!(" ✎ Editing queued [{pos}] — Enter save · Esc cancel ");
        let short = format!(" ✎ [{pos}] ");
        let label = if composer_inner_width as usize >= str_display_width(&full) { full } else { format!(" ✎ Editing [{pos}] ") };
        let reserve = visible_completion_hint.map_or(0, |h| str_display_width(h) + 1);
        let budget = (composer_inner_width as usize).saturating_sub(reserve);
        let style = Style::default().fg(theme.accent).add_modifier(Modifier::BOLD);
        if budget >= str_display_width(&label) {
            composer_block = composer_block.title_top(Line::from(Span::styled(label, style)).left_aligned());
        } else if budget >= str_display_width(&short) {
            composer_block = composer_block.title_top(Line::from(Span::styled(short, style)).left_aligned());
        }
    } else if state.composer.input_buffer.trim_start().starts_with('!') && composer_area.width >= 14 {
        let reserve = visible_completion_hint.map_or(0, |h| str_display_width(h) + 1);
        if (composer_inner_width as usize).saturating_sub(reserve) >= 9 {
            composer_block = composer_block.title_top(
                Line::from(Span::styled(
                    " ! shell ",
                    Style::default()
                        .fg(theme.warning)
                        .add_modifier(Modifier::BOLD),
                ))
                .left_aligned(),
            );
        }
    }
    if let Some(hint) = completion_hint {
        if composer_inner_width as usize >= str_display_width(&hint) {
            composer_block = composer_block.title_top(
                Line::from(Span::styled(hint, Style::default().fg(theme.muted))).right_aligned(),
            );
        }
    } else if !is_editing_queued
        && state.is_thread_busy_or_permission(thread_id)
        && composer_inner_width >= 18
    {
        let busy_hint = if composer_inner_width >= 48 && state.is_thread_busy(thread_id) {
            " Enter queue · Ctrl+Enter steer · Ctrl+C cancel "
        } else if composer_inner_width >= 32 {
            " Enter queue · Ctrl+Enter steer "
        } else {
            " Ctrl+Enter steer "
        };
        let right_hint_w = if composer_inner_width as usize >= str_display_width(busy_hint) {
            composer_block = composer_block.title_top(
                Line::from(Span::styled(busy_hint, Style::default().fg(theme.muted)))
                    .right_aligned(),
            );
            str_display_width(busy_hint)
        } else {
            0
        };
        if !state.composer.input_buffer.trim_start().starts_with('!')
            && !state
                .composer
                .editing_queued
                .as_ref()
                .is_some_and(|e| e.thread_id == thread_id)
        {
            let left_budget = (composer_inner_width as usize).saturating_sub(right_hint_w + 1);
            if left_budget >= 14 {
                if let Some(cancel_preview) = state.thread_store.cancelling_threads.get(thread_id) {
                    let prefix = " ⊘ Cancelling \"";
                    let inner_max = left_budget.saturating_sub(str_display_width(prefix) + 2);
                    if inner_max >= 3 {
                        let clipped =
                            crate::app::truncate_preview_text(cancel_preview, inner_max);
                        composer_block = composer_block.title_top(
                            Line::from(Span::styled(
                                format!("{prefix}{clipped}\" "),
                                Style::default().fg(theme.warning),
                            ))
                            .left_aligned(),
                        );
                    }
                } else if let Some(preview) =
                    state.active_turn_preview(thread_id, left_budget.saturating_sub(6).min(28))
                {
                    composer_block = composer_block.title_top(
                        Line::from(vec![
                            Span::styled(" ● ", Style::default().fg(theme.accent)),
                            Span::styled(
                                format!("\"{preview}\" "),
                                Style::default().fg(theme.muted),
                            ),
                        ])
                        .left_aligned(),
                    );
                }
            }
        }
    }
    if let Some(footer_line) =
        super::pane_telemetry::format_agent_footer_line(state, thread_id, composer_area.width, theme)
    {
        composer_block = composer_block.title_bottom(footer_line.right_aligned());
    }

    let c_inner = composer_block.inner(composer_area);
    let composer_inner = (c_inner.width > 0 && c_inner.height > 0).then_some(c_inner);
    f.render_widget(composer_block, composer_area);

    let chips_row_height = if let Some(inner) = composer_inner {
        if !state.composer.pending_attachments.is_empty() && inner.height >= 2 {
            let chips_area = Rect::new(inner.x, inner.y, inner.width, 1);
            render_composer_attachment_chips(f, chips_area, &state.composer.pending_attachments, theme)
        } else {
            0
        }
    } else {
        0
    };

    let inner_height = c_inner.height.saturating_sub(chips_row_height).max(1);
    let mut composer_scroll_y = state
        .composer.composer_scroll_y
        .min(visual_line_count.saturating_sub(inner_height));
    if composer_layout.cursor_row < composer_scroll_y {
        composer_scroll_y = composer_layout.cursor_row;
    } else if composer_layout.cursor_row >= composer_scroll_y + inner_height {
        composer_scroll_y = composer_layout.cursor_row + 1 - inner_height;
    }

    if let Some(inner) = composer_inner {
        let content_y = inner.y + chips_row_height;
        let content_h = inner.height.saturating_sub(chips_row_height);
        let gutter_w = composer_gutter_width(inner.width);
        if gutter_w > 0 && composer_scroll_y == 0 && content_h > 0 {
            render_composer_prompt_gutter(
                f,
                Rect::new(inner.x, content_y, gutter_w, 1),
                composer_focused,
                theme,
            );
        }
        let text_area = Rect::new(
            inner.x + gutter_w,
            content_y,
            inner.width.saturating_sub(gutter_w),
            content_h,
        );
        if state.composer.input_buffer.is_empty()
            && state.composer.pending_attachments.is_empty()
            && text_area.width >= 12
            && text_area.height > 0
        {
            let placeholder = if text_area.width >= 24 {
                "Message agent... (/:)"
            } else {
                "Message..."
            };
            let placeholder_line = Line::from(Span::styled(
                placeholder,
                Style::default()
                    .fg(theme.muted)
                    .add_modifier(Modifier::ITALIC),
            ));
            f.render_widget(ratatui::widgets::Paragraph::new(placeholder_line), text_area);
        } else {
            f.render_widget(
                ratatui::widgets::Paragraph::new(composer_layout.lines)
                    .scroll((composer_scroll_y, 0)),
                text_area,
            );
        }

        if composer_focused
            && !state.has_active_modal()
            && !state.is_control_tower_visible()
            && !state.interaction.transcript_search.editing
            && text_area.width > 0
            && text_area.height > 0
        {
            let visible_row = composer_layout.cursor_row.saturating_sub(composer_scroll_y);
            if let Some(ghost) = active_ghost {
                if composer_layout.cursor_row >= composer_scroll_y && visible_row < text_area.height
                {
                    render_composer_ghost_suffix(
                        f,
                        text_area,
                        composer_layout.cursor_col,
                        visible_row,
                        ghost,
                        theme,
                    );
                }
            }
            let cursor_x = text_area.x
                + composer_layout
                    .cursor_col
                    .min(text_area.width.saturating_sub(1));
            let cursor_y = text_area.y + visible_row.min(text_area.height.saturating_sub(1));
            f.set_cursor_position(ratatui::layout::Position::new(cursor_x, cursor_y));
        }
    }

    let popup_area = if composer_focused
        && state.worktree_panel.worktree_autocomplete_open
        && !state.has_active_modal()
        && !state.is_control_tower_visible()
    {
        super::modals::render_worktree_autocomplete_popup(f, composer_area, state, theme)
    } else if composer_focused
        && !state.has_active_modal()
        && !state.is_control_tower_visible()
        && !state.interaction.transcript_search.editing
    {
        super::slash_popup::render_slash_popup(f, composer_area, state, theme)
    } else {
        None
    };

    ComposerPaneRenderOutput {
        scroll_y: composer_scroll_y,
        inner: composer_inner,
        popup_area,
    }
}
