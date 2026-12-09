use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use crate::app::{
    AppState, QuickSwitcherKind, QuickSwitcherMatch, QuickSwitcherModal, UnreadBadge,
};
use crate::theme::ThemePalette;

use super::agent_picker::palette_window_bounds;
use super::chrome::{truncate_single_line, TextDisplayMetrics, UnicodeTextDisplayMetrics};
use super::help_modal::highlight_spans;
use super::layout::rounded_block;
use super::palette_modal::visible_input_window;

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

fn kind_glyph_and_color(
    kind: QuickSwitcherKind,
    terminal_exit_code: Option<Option<i32>>,
    theme: &ThemePalette,
) -> (&'static str, Color) {
    match kind {
        QuickSwitcherKind::Agent => ("✦ ", theme.accent),
        QuickSwitcherKind::Terminal => {
            let color = match terminal_exit_code {
                Some(Some(c)) if c != 0 => theme.error,
                Some(_) => theme.muted,
                None => theme.accent,
            };
            (">_ ", color)
        }
        QuickSwitcherKind::Group => ("▸ ", theme.accent),
    }
}

fn status_badge_for_match(
    m: &QuickSwitcherMatch<'_>,
    theme: &ThemePalette,
) -> Option<(&'static str, Color, bool)> {
    let item = m.item;
    if item.unread_badge == Some(UnreadBadge::Attention) || item.status.is_attention() {
        Some((" !", theme.error, true))
    } else if item.unread_badge == Some(UnreadBadge::Completed) {
        Some((" ✓", theme.success, false))
    } else if item.status.is_running() {
        Some((" ●", theme.warning, false))
    } else {
        None
    }
}

struct MetaSegment {
    text: String,
    positions: Vec<usize>,
    base_style: Style,
    hl_style: Style,
}

fn build_meta_segments(
    m: &QuickSwitcherMatch<'_>,
    base_muted: Style,
    hl_style: Style,
    branch_style: Style,
) -> Vec<MetaSegment> {
    let item = m.item;
    let mut segs = Vec::new();
    if let Some(ref provider) = item.agent_provider {
        let positions = m.provider_positions.iter().map(|&p| p + 1).collect();
        segs.push(MetaSegment {
            text: format!("[{provider}]"),
            positions,
            base_style: base_muted,
            hl_style,
        });
    }
    if let Some(ref branch) = item.git_branch {
        let positions = m.branch_positions.iter().map(|&p| p + 2).collect();
        segs.push(MetaSegment {
            text: format!("⎇ {branch}"),
            positions,
            base_style: branch_style,
            hl_style,
        });
    }
    if let Some(ref ws) = item.workspace_label {
        segs.push(MetaSegment {
            text: ws.clone(),
            positions: m.workspace_positions.clone(),
            base_style: base_muted,
            hl_style,
        });
    } else if let Some(ref grp) = item.group_label {
        segs.push(MetaSegment {
            text: grp.clone(),
            positions: Vec::new(),
            base_style: base_muted,
            hl_style,
        });
    }
    segs
}

fn render_quick_switcher_row(
    m: &QuickSwitcherMatch<'_>,
    is_sel: bool,
    width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let metrics = UnicodeTextDisplayMetrics;
    let item = m.item;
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

    let (glyph, glyph_color) = kind_glyph_and_color(item.kind, item.terminal_exit_code, theme);
    let glyph_span = Span::styled(glyph, with_bg(Style::default().fg(glyph_color)));

    let title_base = with_bg(
        Style::default()
            .fg(if is_sel {
                theme.selection_fg
            } else if item.is_active {
                theme.user_accent
            } else {
                theme.text
            })
            .add_modifier(Modifier::BOLD),
    );
    let title_hl = with_bg(
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
    );
    let muted_style = with_bg(Style::default().fg(theme.muted));
    let meta_hl = with_bg(
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
    );
    let branch_style = with_bg(Style::default().fg(theme.accent_secondary));

    let status_badge = status_badge_for_match(m, theme);
    let pin_badge = item.pinned_slot.map(|_| " 📌");

    let left_prefix_w = 2 + metrics.display_width(glyph);
    let badge_w = status_badge.map_or(0, |(s, _, _)| metrics.display_width(s))
        + pin_badge.map_or(0, |p| metrics.display_width(p));

    let meta_segs = build_meta_segments(m, muted_style, meta_hl, branch_style);
    let full_meta_w: usize = if meta_segs.is_empty() {
        0
    } else {
        meta_segs
            .iter()
            .map(|s| metrics.display_width(&s.text))
            .sum::<usize>()
            + (meta_segs.len() - 1)
    };

    let avail_after_prefix = width.saturating_sub(left_prefix_w + badge_w + 1);
    let raw_title_w = metrics.display_width(&item.display_title);

    let (title_budget, meta_budget) = if full_meta_w == 0 || avail_after_prefix < 18 {
        (avail_after_prefix, 0)
    } else if raw_title_w + full_meta_w + 2 <= avail_after_prefix {
        (raw_title_w, full_meta_w)
    } else {
        let min_title = (avail_after_prefix / 2).max(14).min(raw_title_w);
        let remaining_for_meta = avail_after_prefix.saturating_sub(min_title + 2);
        let actual_meta = remaining_for_meta.min(full_meta_w);
        let title_w = avail_after_prefix.saturating_sub(if actual_meta > 0 {
            actual_meta + 2
        } else {
            0
        });
        (title_w, actual_meta)
    };

    let (title_text, title_pos) =
        truncate_chars_with_positions(&item.display_title, title_budget, &m.title_positions);
    let mut used = left_prefix_w + metrics.display_width(&title_text) + badge_w;

    let mut spans = vec![marker, glyph_span];
    spans.extend(highlight_spans(&title_text, &title_pos, title_base, title_hl));

    if let Some((glyph_s, color, bold)) = status_badge {
        let mut style = with_bg(Style::default().fg(color));
        if bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        spans.push(Span::styled(glyph_s, style));
    }
    if let Some(pin) = pin_badge {
        spans.push(Span::styled(pin, with_bg(Style::default().fg(theme.accent))));
    }

    let mut rendered_meta: Vec<Span<'static>> = Vec::new();
    let mut rendered_meta_w = 0usize;
    if meta_budget >= 4 && !meta_segs.is_empty() {
        for seg in meta_segs {
            let sep_w = usize::from(!rendered_meta.is_empty());
            let remaining = meta_budget.saturating_sub(rendered_meta_w + sep_w);
            if remaining < 3 {
                break;
            }
            let seg_w = metrics.display_width(&seg.text);
            let (seg_text, seg_pos) = if seg_w <= remaining {
                (seg.text, seg.positions)
            } else {
                truncate_chars_with_positions(&seg.text, remaining, &seg.positions)
            };
            let actual_w = metrics.display_width(&seg_text);
            if actual_w == 0 {
                continue;
            }
            if sep_w > 0 {
                rendered_meta.push(Span::styled(" ", with_bg(Style::default())));
                rendered_meta_w += 1;
            }
            rendered_meta.extend(highlight_spans(
                &seg_text,
                &seg_pos,
                seg.base_style,
                seg.hl_style,
            ));
            rendered_meta_w += actual_w;
        }
    }

    if rendered_meta_w > 0 && width > used + rendered_meta_w + 1 {
        let gap = width.saturating_sub(used + rendered_meta_w + 1).max(1);
        spans.push(Span::styled(" ".repeat(gap), with_bg(Style::default())));
        spans.extend(rendered_meta);
        used += gap + rendered_meta_w;
    }

    if is_sel && width > used {
        spans.push(Span::styled(
            " ".repeat(width - used),
            with_bg(Style::default()),
        ));
    }

    Line::from(spans)
}

pub(super) fn render_quick_switcher_modal(
    f: &mut Frame,
    area: Rect,
    modal: &QuickSwitcherModal,
    state: &AppState,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let theme = &state.theme_palette;
    let matches = modal.filtered_matches();
    let total_count = modal.items.len();
    let matched_count = matches.len();

    let desired_list = matched_count.clamp(12, 18);
    let content_rows = 1 + desired_list + 1;
    let popup_width = area.width.saturating_sub(6).clamp(40, 84).min(area.width);
    let popup_height = (content_rows as u16 + 2)
        .min(area.height.saturating_sub(2).max(7))
        .min(area.height.max(1));
    let popup_x = area.x + area.width.saturating_sub(popup_width) / 2;
    let popup_y = area.y + area.height.saturating_sub(popup_height) / 2;
    let popup_area = Rect::new(popup_x, popup_y, popup_width, popup_height);

    f.render_widget(Clear, popup_area);
    let counter_text = format!(" {matched_count}/{total_count} ");
    let block = rounded_block(theme, true)
        .title(" ᛇ Switch Thread / Shell ")
        .title_top(
            Line::from(Span::styled(counter_text, Style::default().fg(theme.muted)))
                .right_aligned(),
        );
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
    let max_input_w = inner.width.saturating_sub(3) as usize;
    let (visible_query, cursor_col) = if modal.query.is_empty() {
        ("", 0)
    } else {
        visible_input_window(&modal.query, modal.cursor, max_input_w.max(1))
    };

    let prompt_span = Span::styled(
        "> ",
        Style::default()
            .fg(theme.accent)
            .bg(input_bg)
            .add_modifier(Modifier::BOLD),
    );
    let input_line = if modal.query.is_empty() {
        let placeholder = truncate_single_line(
            "type title, branch, repo, agent, shell...",
            inner.width.saturating_sub(3) as usize,
        );
        Line::from(vec![
            prompt_span,
            Span::styled(placeholder, Style::default().fg(theme.muted).bg(input_bg)),
        ])
    } else {
        Line::from(vec![
            prompt_span,
            Span::styled(
                visible_query.to_string(),
                Style::default().fg(theme.text).bg(input_bg),
            ),
        ])
    };
    f.render_widget(
        Paragraph::new(input_line).style(Style::default().bg(input_bg)),
        input_rect,
    );
    f.set_cursor_position(Position::new(
        input_rect.x + (2 + cursor_col).min(inner.width.saturating_sub(1)),
        input_rect.y,
    ));

    let footer_rows = u16::from(inner.height >= 2);
    let list_h = inner.height.saturating_sub(1 + footer_rows) as usize;
    if list_h > 0 {
        let list_y = inner.y + 1;
        if matches.is_empty() {
            let empty_msg = if total_count == 0 {
                "  No threads or shells available.".to_string()
            } else {
                format!("  No threads matching '{}'", modal.query.trim())
            };
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    truncate_single_line(&empty_msg, inner.width as usize),
                    Style::default().fg(theme.muted),
                ))),
                Rect::new(inner.x, list_y, inner.width, 1),
            );
        } else {
            let (win_start, sel_idx) =
                palette_window_bounds(matches.len(), modal.selected_idx, list_h);
            for (row_i, (abs_i, matched_entry)) in matches
                .iter()
                .enumerate()
                .skip(win_start)
                .take(list_h)
                .enumerate()
            {
                let is_sel = abs_i == sel_idx;
                let row_rect = Rect::new(inner.x, list_y + row_i as u16, inner.width, 1);
                let line =
                    render_quick_switcher_row(matched_entry, is_sel, inner.width as usize, theme);
                let mut p = Paragraph::new(line);
                if is_sel {
                    p = p.style(Style::default().bg(theme.selection_bg));
                }
                f.render_widget(p, row_rect);
            }
        }
    }

    if footer_rows == 1 {
        let footer = truncate_single_line(
            " Enter switch · Tab / Alt+↵ pin · Esc close ",
            inner.width as usize,
        );
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                footer,
                Style::default().fg(theme.muted),
            ))),
            Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
        );
    }
}
