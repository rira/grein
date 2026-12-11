use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use crate::app::{AppState, PaletteEntry};
use crate::search::clamp_char_boundary;
use crate::theme::ThemePalette;

use super::agent_picker::palette_window_bounds;
use super::chrome::{truncate_single_line, TextDisplayMetrics, UnicodeTextDisplayMetrics};
use super::help_modal::highlight_spans;
use super::layout::rounded_block;

fn truncate_chars_with_positions(
    text: &str,
    max_width: usize,
    positions: &[usize],
) -> (String, Vec<usize>) {
    let metrics = UnicodeTextDisplayMetrics;
    if max_width == 0 {
        return (String::new(), Vec::new());
    }
    if metrics.display_width(text) <= max_width {
        return (text.to_string(), positions.to_vec());
    }
    if max_width == 1 {
        let (prefix, _) = metrics.truncate_to_width(text, 1);
        let kept_chars = prefix.chars().count();
        let filtered = positions.iter().copied().filter(|&p| p < kept_chars).collect();
        return (prefix.to_string(), filtered);
    }
    let (prefix, _) = metrics.truncate_to_width(text, max_width - 1);
    let kept_chars = prefix.chars().count();
    let mut out = String::with_capacity(prefix.len() + '…'.len_utf8());
    out.push_str(prefix);
    out.push('…');
    let filtered = positions.iter().copied().filter(|&p| p < kept_chars).collect();
    (out, filtered)
}

fn render_palette_command_row(
    entry: &PaletteEntry,
    is_sel: bool,
    width: usize,
    state: &AppState,
    theme: &ThemePalette,
) -> Line<'static> {
    let key_str = entry
        .bindable_action
        .filter(|&a| !state.ui_prefs.keymap.chords_for(a).is_empty())
        .map(|a| state.ui_prefs.keymap.display_for(a));
    let metrics = UnicodeTextDisplayMetrics;
    let right_cat = format!("[{}]", entry.category);
    let right_w = metrics.display_width(&right_cat)
        + key_str
            .as_ref()
            .map_or(0, |k| metrics.display_width(k) + 2)
        + 1;

    let cmd_text = format!(":{}", entry.name);
    let cmd_positions: Vec<usize> = entry.name_match_positions.iter().map(|&p| p + 1).collect();
    let cmd_w = metrics.display_width(&cmd_text);

    let bg = if is_sel {
        theme.selection_bg
    } else {
        Color::Reset
    };
    let with_bg = |s: Style| if is_sel { s.bg(bg) } else { s };

    let marker_span = if is_sel {
        Span::styled("▌ ", with_bg(Style::default().fg(theme.selection_bar)))
    } else {
        Span::raw("  ")
    };
    let cmd_base = with_bg(
        Style::default()
            .fg(if is_sel {
                theme.accent
            } else {
                theme.text
            })
            .add_modifier(Modifier::BOLD),
    );
    let cmd_hl = with_bg(
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
    );
    let muted_style = with_bg(Style::default().fg(theme.muted));
    let desc_base = with_bg(Style::default().fg(theme.muted));
    let desc_hl = with_bg(
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    );

    let mut spans = vec![marker_span];
    spans.extend(highlight_spans(&cmd_text, &cmd_positions, cmd_base, cmd_hl));

    let mut used = 2 + cmd_w;
    let show_right = width > used + right_w + 2;
    let max_left = if show_right {
        width.saturating_sub(right_w + 1)
    } else {
        width
    };

    if !entry.arg_hint.is_empty() {
        let hint_len = 1 + metrics.display_width(entry.arg_hint);
        if used + hint_len + 6 < max_left {
            spans.push(Span::styled(format!(" {}", entry.arg_hint), muted_style));
            used += hint_len;
        }
    }

    let sep = " — ";
    let sep_len = metrics.display_width(sep);
    if used + sep_len + 1 < max_left {
        let avail_desc = max_left - used - sep_len;
        let (desc_slice, desc_pos) =
            truncate_chars_with_positions(&entry.description, avail_desc, &entry.desc_match_positions);
        if !desc_slice.is_empty() {
            spans.push(Span::styled(sep, muted_style));
            let slice_len = metrics.display_width(&desc_slice);
            spans.extend(highlight_spans(&desc_slice, &desc_pos, desc_base, desc_hl));
            used += sep_len + slice_len;
        }
    }

    if show_right {
        let gap = width.saturating_sub(used + right_w).max(1);
        spans.push(Span::styled(" ".repeat(gap), with_bg(Style::default())));
        if let Some(kb) = key_str {
            let kb_style = with_bg(
                Style::default()
                    .fg(theme.warning)
                    .add_modifier(Modifier::BOLD),
            );
            spans.push(Span::styled(kb, kb_style));
            spans.push(Span::styled("  ", with_bg(Style::default())));
        }
        spans.push(Span::styled(format!("{right_cat} "), muted_style));
    }

    Line::from(spans)
}

fn render_palette_arg_row(
    cand: &str,
    prefix_chars: usize,
    is_sel: bool,
    width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let bg = if is_sel {
        theme.selection_bg
    } else {
        Color::Reset
    };
    let with_bg = |s: Style| if is_sel { s.bg(bg) } else { s };
    let marker = if is_sel {
        Span::styled("▌ ", with_bg(Style::default().fg(theme.selection_bar)))
    } else {
        Span::raw("  ")
    };
    let base = with_bg(Style::default().fg(if is_sel {
        theme.selection_fg
    } else {
        theme.text
    }));
    let hl = with_bg(
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
    );
    let hl_positions: Vec<usize> = (0..prefix_chars.min(cand.chars().count())).collect();
    let max_cand = width.saturating_sub(if is_sel { 16 } else { 3 });
    let (cand_text, cand_pos) = truncate_chars_with_positions(cand, max_cand, &hl_positions);
    let mut spans = vec![marker];
    spans.extend(highlight_spans(&cand_text, &cand_pos, base, hl));

    if is_sel {
        let metrics = UnicodeTextDisplayMetrics;
        let hint = "Tab complete ";
        let used = 2 + metrics.display_width(&cand_text);
        let hint_w = metrics.display_width(hint);
        if width > used + hint_w + 1 {
            let gap = width - used - hint_w;
            spans.push(Span::styled(" ".repeat(gap), with_bg(Style::default())));
            spans.push(Span::styled(
                hint,
                with_bg(Style::default().fg(theme.muted)),
            ));
        }
    }
    Line::from(spans)
}

pub(super) fn visible_input_window(input: &str, cursor_bytes: usize, max_w: usize) -> (&str, u16) {
    let metrics = UnicodeTextDisplayMetrics;
    let pos = clamp_char_boundary(input, cursor_bytes);
    let prefix = &input[..pos];
    let prefix_w = metrics.display_width(prefix);
    if prefix_w < max_w {
        return (input, prefix_w as u16);
    }
    let mut start_byte = 0usize;
    for (idx, ch) in input[..pos].char_indices() {
        if metrics.display_width(&input[start_byte..pos]) < max_w {
            break;
        }
        start_byte = idx + ch.len_utf8();
    }
    let slice = &input[start_byte..];
    let visible_prefix = &input[start_byte..pos.max(start_byte)];
    let cw = metrics.display_width(visible_prefix) as u16;
    (slice, cw)
}

pub(super) fn render_palette_modal(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &ThemePalette,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let entries = state.palette_entries();
    let arg_cands = state.palette_arg_candidates();

    let item_count = arg_cands
        .as_ref()
        .map_or(entries.len(), |(_, _, _, cands)| cands.len())
        .max(1);
    let header_extra = usize::from(arg_cands.is_some() && !entries.is_empty());
    let desired_list = item_count.min(12) + header_extra;
    let content_rows = 1 + desired_list + 1;

    let popup_width = area.width.saturating_sub(6).clamp(38, 86).min(area.width);
    let popup_height = (content_rows as u16 + 2)
        .min(area.height.saturating_sub(2).max(7))
        .min(area.height.max(1));
    let popup_x = area.x + area.width.saturating_sub(popup_width) / 2;
    let popup_y = area.y + area.height.saturating_sub(popup_height) / 2;
    let popup_area = Rect::new(popup_x, popup_y, popup_width, popup_height);

    f.render_widget(Clear, popup_area);
    let block = rounded_block(theme, true).title(" Command Palette ");
    let inner = block.inner(popup_area);
    f.render_widget(block, popup_area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let input_rect = Rect::new(inner.x, inner.y, inner.width, 1);
    let input_bg = if theme.status_bar_bg != Color::Reset {
        theme.status_bar_bg
    } else {
        theme.selection_bg
    };
    let palette_state = state.modals.palette();
    let palette_input = palette_state.map_or("", |p| p.input.buffer.as_str());
    let palette_cursor = palette_state.map_or(0, |p| p.input.cursor);
    let palette_match_idx = palette_state.map_or(0, |p| p.match_idx);
    let max_input_w = inner.width.saturating_sub(2) as usize;
    let (visible_input, cursor_col) = if palette_input.is_empty() {
        ("", 0)
    } else {
        visible_input_window(palette_input, palette_cursor, max_input_w.max(1))
    };
    let input_line = if palette_input.is_empty() {
        let placeholder = truncate_single_line(
            "Type command or fuzzy filter...",
            inner.width.saturating_sub(3) as usize,
        );
        Line::from(vec![
            Span::styled(
                ":",
                Style::default()
                    .fg(theme.accent)
                    .bg(input_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" {placeholder}"),
                Style::default().fg(theme.muted).bg(input_bg),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(
                ":",
                Style::default()
                    .fg(theme.accent)
                    .bg(input_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                visible_input.to_string(),
                Style::default().fg(theme.text).bg(input_bg),
            ),
        ])
    };
    f.render_widget(
        Paragraph::new(input_line).style(Style::default().bg(input_bg)),
        input_rect,
    );
    f.set_cursor_position(Position::new(
        input_rect.x + (1 + cursor_col).min(inner.width.saturating_sub(1)),
        input_rect.y,
    ));

    let footer_rows = u16::from(inner.height >= 2);
    let list_area_h = inner.height.saturating_sub(1 + footer_rows) as usize;
    if list_area_h > 0 {
        let list_y = inner.y + 1;
        if let Some((_, _, arg_prefix, cands)) = arg_cands {
            let mut offset_y = 0u16;
            if list_area_h >= 2 {
                if let Some(cmd_entry) = entries.first() {
                    let hint = if cmd_entry.arg_hint.is_empty() {
                        format!(" :{} — {}", cmd_entry.name, cmd_entry.description)
                    } else {
                        format!(
                            " :{} {} — {}",
                            cmd_entry.name, cmd_entry.arg_hint, cmd_entry.description
                        )
                    };
                    let header_line = Line::from(Span::styled(
                        truncate_single_line(&hint, inner.width as usize),
                        Style::default().fg(theme.muted),
                    ));
                    f.render_widget(
                        Paragraph::new(header_line),
                        Rect::new(inner.x, list_y, inner.width, 1),
                    );
                    offset_y = 1;
                }
            }
            let cand_h = list_area_h.saturating_sub(offset_y as usize);
            let (win_start, sel_idx) =
                palette_window_bounds(cands.len(), palette_match_idx, cand_h);
            let prefix_chars = arg_prefix.chars().count();
            for (row_i, (abs_i, cand)) in cands
                .iter()
                .enumerate()
                .skip(win_start)
                .take(cand_h)
                .enumerate()
            {
                let is_sel = abs_i == sel_idx;
                let row_rect = Rect::new(inner.x, list_y + offset_y + row_i as u16, inner.width, 1);
                let line = render_palette_arg_row(
                    cand,
                    prefix_chars,
                    is_sel,
                    inner.width as usize,
                    theme,
                );
                let mut p = Paragraph::new(line);
                if is_sel {
                    p = p.style(Style::default().bg(theme.selection_bg));
                }
                f.render_widget(p, row_rect);
            }
        } else if entries.is_empty() {
            let empty_line = Line::from(Span::styled(
                "  No matching commands",
                Style::default().fg(theme.muted),
            ));
            f.render_widget(
                Paragraph::new(empty_line),
                Rect::new(inner.x, list_y, inner.width, 1),
            );
        } else {
            let (win_start, sel_idx) =
                palette_window_bounds(entries.len(), palette_match_idx, list_area_h);
            for (row_i, (abs_i, entry)) in entries
                .iter()
                .enumerate()
                .skip(win_start)
                .take(list_area_h)
                .enumerate()
            {
                let is_sel = abs_i == sel_idx;
                let row_rect = Rect::new(inner.x, list_y + row_i as u16, inner.width, 1);
                let line =
                    render_palette_command_row(entry, is_sel, inner.width as usize, state, theme);
                let mut p = Paragraph::new(line);
                if is_sel {
                    p = p.style(Style::default().bg(theme.selection_bg));
                }
                f.render_widget(p, row_rect);
            }
        }
    }

    if footer_rows == 1 {
        let footer_text = truncate_single_line(
            " ↑/↓ Select · Tab Complete · Enter Run · Esc Close",
            inner.width as usize,
        );
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                footer_text,
                Style::default().fg(theme.muted),
            ))),
            Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
        );
    }
}
