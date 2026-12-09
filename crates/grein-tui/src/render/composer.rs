use crate::markdown::{
    char_display_width, find_closing_backtick_run, find_closing_single_star,
    find_closing_star_run, find_closing_tilde_run, parse_opening_fence,
};
use crate::search::clamp_char_boundary;
use crate::syntax::{highlight_code_line_with_comment_color, Lang};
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

fn is_closing_fence_line(trimmed: &str, fence_char: char, min_len: usize) -> bool {
    let count = trimmed.bytes().take_while(|&b| b == fence_char as u8).count();
    count >= min_len && trimmed[count..].trim().is_empty()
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
        let ch = text[i..].chars().next().unwrap();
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

pub(crate) fn style_composer_markdown(input: &str, theme: &ThemePalette) -> Vec<Style> {
    let base = Style::default().fg(theme.user_text);
    let mut styles = vec![base; input.len()];
    let mut active_fence: Option<(char, usize, Lang, bool)> = None;
    let mut line_start = 0usize;

    for line in input.split('\n') {
        let line_end = line_start + line.len();
        let trimmed = line.trim();

        if let Some((fence_char, fence_len, lang, ref mut in_block_comment)) = active_fence {
            if is_closing_fence_line(trimmed, fence_char, fence_len) {
                styles[line_start..line_end].fill(Style::default().fg(theme.muted));
                active_fence = None;
            } else if lang == Lang::Plain {
                styles[line_start..line_end].fill(Style::default().fg(theme.inline_code));
            } else {
                let hl = highlight_code_line_with_comment_color(
                    lang,
                    line,
                    in_block_comment,
                    theme.code_comment,
                );
                let mut offset = 0usize;
                for span in hl.spans {
                    let span_len = span.content.len();
                    let mut st = span.style;
                    if st.fg == Some(Color::Reset) && theme.text != Color::Reset {
                        st.fg = Some(theme.text);
                    }
                    let end = (offset + span_len).min(line.len());
                    styles[line_start + offset..line_start + end].fill(st);
                    offset = end;
                }
            }
        } else if let Some((fence_char, fence_len, tag)) = parse_opening_fence(line) {
            styles[line_start..line_end].fill(Style::default().fg(theme.muted));
            active_fence = Some((fence_char, fence_len, Lang::from_fence_tag(&tag), false));
        } else {
            style_inline_markdown(
                line,
                &mut styles[line_start..line_end],
                base,
                theme.muted,
                theme.inline_code,
                theme.inline_code_bg,
            );
        }

        line_start = line_end + 1;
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
            let ch = logical_line[idx..].chars().next().unwrap();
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
                let mut word_w = 0usize;
                while idx < bytes.len() {
                    let wch = logical_line[idx..].chars().next().unwrap();
                    if wch.is_whitespace() {
                        break;
                    }
                    word_w += char_display_width(wch);
                    idx += wch.len_utf8();
                }
                let word = &logical_line[word_start..idx];
                if max_width.is_some_and(|w| cur_w > 0 && cur_w + word_w > w && word_w <= w) {
                    out_lines.push(take_styled_line(&mut cur_spans));
                    out_rows.push(ComposerVisualRow {
                        stops: std::mem::take(&mut cur_stops),
                    });
                    cur_w = 0;
                }
                for (rel_idx, wch) in word.char_indices() {
                    let byte_idx = line_start + word_start + rel_idx;
                    let cw = char_display_width(wch);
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
                    push_styled_char(&mut cur_spans, wch, style);
                    cur_w += cw;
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

fn clip_to_display_width(text: &str, max_width: usize) -> String {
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

pub(super) fn render_composer_pane(
    f: &mut Frame,
    composer_area: Rect,
    state: &crate::app::AppState,
    thread_id: &str,
    composer_focused: bool,
    composer_layout: ComposerVisualLayout,
    visual_line_count: u16,
) -> (u16, Option<Rect>) {
    let theme = &state.theme_palette;
    let composer_inner_width = composer_area.width.saturating_sub(2);
    let active_completion = state.composer_completion.as_ref().filter(|ac| {
        composer_focused
            && !state.has_active_modal()
            && !state.transcript_search.editing
            && !state.worktree_autocomplete_open
            && state.composer_autocomplete_enabled
            && ac.active().is_some()
    });
    let active_ghost = active_completion
        .and_then(|ac| ac.active())
        .map(|s| s.insert_suffix.as_str());
    let mut composer_block = super::layout::rounded_block(theme, composer_focused);
    if let Some(ac) = active_completion {
        let counter = format!("{}/{}", ac.selected_idx + 1, ac.matches.len());
        let hint = if composer_inner_width >= 34 {
            format!(" Tab/C-y accept · {counter} ")
        } else {
            format!(" {counter} ")
        };
        if composer_inner_width as usize >= hint.len() {
            composer_block = composer_block.title_top(
                Line::from(Span::styled(hint, Style::default().fg(theme.muted))).right_aligned(),
            );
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
        if !state.pending_attachments.is_empty() && inner.height >= 2 {
            let chips_area = Rect::new(inner.x, inner.y, inner.width, 1);
            render_composer_attachment_chips(f, chips_area, &state.pending_attachments, theme)
        } else {
            0
        }
    } else {
        0
    };

    let inner_height = c_inner.height.saturating_sub(chips_row_height).max(1);
    let mut composer_scroll_y = state
        .composer_scroll_y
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
        f.render_widget(
            ratatui::widgets::Paragraph::new(composer_layout.lines)
                .scroll((composer_scroll_y, 0)),
            text_area,
        );

        if composer_focused
            && !state.has_active_modal()
            && !state.transcript_search.editing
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

    if composer_focused && state.worktree_autocomplete_open && !state.has_active_modal() {
        super::modals::render_worktree_autocomplete_popup(f, composer_area, state);
    } else if composer_focused && !state.has_active_modal() && !state.transcript_search.editing {
        super::slash_popup::render_slash_popup(f, composer_area, state);
    }

    (composer_scroll_y, composer_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemePreset;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn test_layout_composer_zero_and_single_width_with_cjk_emoji_and_tabs() {
        let zero = layout_composer_visual_rows("abc\t中😀", 3, Some(0));
        assert_eq!(zero.lines.len(), 1);
        assert_eq!(zero.cursor_col, 0);
        assert_eq!(zero.cursor_row, 0);

        let one = layout_composer_visual_rows("a\tb中😀c", 0, Some(1));
        assert!(one.lines.len() >= 5);
        assert_eq!(one.cursor_col, 0);

        let end_cursor = layout_composer_visual_rows("ab", 2, Some(2));
        assert_eq!(end_cursor.cursor_row, 1);
        assert_eq!(end_cursor.cursor_col, 0);

        assert_eq!(clip_to_display_width("a中b\nc", 3), "a中");
        assert_eq!(clip_to_display_width("😀x", 1), "");

        let backend = TestBackend::new(10, 4);
        let mut terminal = Terminal::new(backend).unwrap();
        let theme = ThemePalette::default();
        terminal
            .draw(|f| {
                render_composer_ghost_suffix(f, Rect::new(0, 0, 5, 2), 2, 0, "hello world", &theme);
                render_composer_ghost_suffix(f, Rect::new(0, 0, 0, 0), 0, 0, "hello", &theme);
                render_composer_ghost_suffix(f, Rect::new(0, 0, 5, 2), 5, 0, "hello", &theme);
            })
            .unwrap();
        let cell = &terminal.backend().buffer()[(2, 0)];
        assert_eq!(cell.symbol(), "h");
        assert_eq!(cell.fg, theme.ghost_text);
        assert_eq!(cell.bg, theme.panel_bg);
        assert!(cell.modifier.contains(Modifier::ITALIC));

        let ansi = ThemePalette::from_preset(ThemePreset::Ansi);
        terminal
            .draw(|f| {
                render_composer_ghost_suffix(f, Rect::new(0, 0, 5, 2), 1, 0, "ok", &ansi);
            })
            .unwrap();
        let ansi_cell = &terminal.backend().buffer()[(1, 0)];
        assert_eq!(ansi_cell.fg, ansi.ghost_text);
        assert_eq!(ansi_cell.bg, Color::Reset);
        assert!(ansi_cell.modifier.contains(Modifier::ITALIC));
    }

    #[test]
    fn test_attachment_chips_formatting_and_rendering() {
        let png_b64 = "A".repeat(12 * 1024 * 4 / 3);
        let jpg_b64 = "B".repeat(48 * 1024 * 4 / 3);
        let attachments = vec![
            grein_core::ImageAttachment {
                mime_type: "image/png".to_string(),
                data_base64: png_b64,
                label: None,
            },
            grein_core::ImageAttachment {
                mime_type: "image/jpeg".to_string(),
                data_base64: jpg_b64,
                label: None,
            },
        ];
        assert_eq!(
            format_attachment_chip(1, &attachments[0]),
            "[img 1 · PNG · 12KB]"
        );
        assert_eq!(
            format_attachment_chip(2, &attachments[1]),
            "[img 2 · JPEG · 48KB]"
        );

        let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
        let backend = TestBackend::new(60, 3);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                let rows = render_composer_attachment_chips(
                    f,
                    Rect::new(0, 0, 60, 3),
                    &attachments,
                    &theme,
                );
                assert_eq!(rows, 1);
            })
            .unwrap();
        let row_text: String = (0..60)
            .map(|x| terminal.backend().buffer()[(x, 0)].symbol().to_string())
            .collect();
        assert!(
            row_text.contains("[img 1 · PNG · 12KB]  [img 2 · JPEG · 48KB]"),
            "{row_text}"
        );
        let first_cell = &terminal.backend().buffer()[(0, 0)];
        assert_eq!(first_cell.fg, theme.accent);
        assert_eq!(first_cell.bg, theme.selection_bg);

        // Narrow area clips cleanly with +1 overflow badge without panic
        let narrow = build_attachment_chips_line(&attachments, 25, &theme).unwrap();
        let narrow_text: String = narrow.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(narrow_text.contains("[img 1 · PNG · 12KB]"), "{narrow_text}");
        assert!(narrow_text.contains("+1"), "{narrow_text}");
    }

    #[test]
    fn test_style_composer_markdown_and_stops_invariance() {
        let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
        let sample = "Plain `*not italic*` ***both*** **bold** *ital* ~~strike~~\n```rust\n// comment\nlet x = 1;\n```\n```\nunlabeled\n```";
        let styles = style_composer_markdown(sample, &theme);
        assert_eq!(styles.len(), sample.len());

        let code_start = sample.find("*not italic*").unwrap();
        assert_eq!(styles[code_start - 1].fg, Some(theme.muted));
        assert_eq!(styles[code_start].fg, Some(theme.inline_code));
        assert_eq!(styles[code_start].bg, Some(theme.inline_code_bg));
        assert!(!styles[code_start].add_modifier.contains(Modifier::ITALIC));

        let both_start = sample.find("both").unwrap();
        assert!(styles[both_start].add_modifier.contains(Modifier::BOLD | Modifier::ITALIC));
        assert_eq!(styles[both_start - 1].fg, Some(theme.muted));

        let bold_start = sample.find("bold").unwrap();
        assert!(styles[bold_start].add_modifier.contains(Modifier::BOLD));

        let ital_start = sample.find("ital*").unwrap();
        assert!(styles[ital_start].add_modifier.contains(Modifier::ITALIC));

        let strike_start = sample.find("strike").unwrap();
        assert!(styles[strike_start].add_modifier.contains(Modifier::CROSSED_OUT));

        let comment_start = sample.find("// comment").unwrap();
        assert_eq!(styles[comment_start].fg, Some(theme.code_comment));

        let unlab_start = sample.find("unlabeled").unwrap();
        assert_eq!(styles[unlab_start].fg, Some(theme.inline_code));
        assert_eq!(styles[unlab_start].bg, None);

        let ansi = ThemePalette::from_preset(ThemePreset::Ansi);
        let ansi_styles = style_composer_markdown("hi `code`", &ansi);
        let ansi_code_idx = "hi `code`".find("code").unwrap();
        assert_eq!(ansi_styles[ansi_code_idx].fg, Some(Color::LightCyan));
        assert_eq!(ansi_styles[ansi_code_idx].bg, None);

        for width in [None, Some(12), Some(20), Some(40)] {
            for pos in [0, 10, sample.len() / 2, sample.len()] {
                let plain = layout_composer_visual_rows(sample, pos, width);
                let styled = layout_composer_visual_rows_styled(sample, pos, width, Some(&theme));
                assert_eq!(plain.lines.len(), styled.lines.len());
                assert_eq!(plain.cursor_col, styled.cursor_col);
                assert_eq!(plain.cursor_row, styled.cursor_row);
                assert_eq!(plain.rows.len(), styled.rows.len());
                for (p_row, s_row) in plain.rows.iter().zip(styled.rows.iter()) {
                    assert_eq!(p_row.stops, s_row.stops);
                }
            }
        }
    }

    #[test]
    fn test_composer_gutter_width_and_prompt_render() {
        assert_eq!(composer_gutter_width(0), 0);
        assert_eq!(composer_gutter_width(3), 0);
        assert_eq!(composer_gutter_width(4), COMPOSER_PROMPT_GUTTER_WIDTH);
        assert_eq!(composer_text_width(0), 0);
        assert_eq!(composer_text_width(5), 3);
        assert_eq!(composer_text_width(6), 2);
        assert_eq!(composer_text_width(80), 76);

        let theme = ThemePalette::from_preset(ThemePreset::TokyoNight);
        let backend = TestBackend::new(10, 2);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                render_composer_prompt_gutter(f, Rect::new(0, 0, 2, 1), true, &theme);
                render_composer_prompt_gutter(f, Rect::new(0, 1, 2, 1), false, &theme);
                render_composer_prompt_gutter(f, Rect::new(0, 0, 1, 1), true, &theme);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        assert_eq!(buf[(0, 0)].symbol(), "ᛇ");
        assert_eq!(buf[(1, 0)].symbol(), " ");
        assert_eq!(buf[(0, 0)].fg, theme.accent);
        assert!(buf[(0, 0)].modifier.contains(Modifier::BOLD));

        assert_eq!(buf[(0, 1)].symbol(), "ᛇ");
        assert_eq!(buf[(0, 1)].fg, theme.muted);
        assert!(!buf[(0, 1)].modifier.contains(Modifier::BOLD));
    }
}
