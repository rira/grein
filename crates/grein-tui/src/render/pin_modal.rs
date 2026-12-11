use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use ratatui::Frame;

use crate::split::{PinSlotOption, PinSlotPickerModal};
use crate::theme::ThemePalette;

use super::chrome::{display_width, truncate_single_line};
use super::layout::{rounded_block, theme_text_style};
use super::quick_switcher_modal::{centered_modal_rect, PinModalGeometry};

pub(crate) fn pin_slot_picker_layout(
    area: Rect,
    modal: &PinSlotPickerModal,
) -> Option<(PinModalGeometry, bool)> {
    if area.width < 12 || area.height < 8 || modal.options.is_empty() {
        return None;
    }
    let rows_count = modal.options.len().div_ceil(2) as u16;
    let max_preview_lines = modal
        .options
        .iter()
        .map(|o| o.ascii_preview.len() as u16)
        .max()
        .unwrap_or(3);

    let bordered_card_h = max_preview_lines + 3;
    let compact_card_h = max_preview_lines + 1;
    let needed_bordered_h = 2 + 1 + rows_count * bordered_card_h + 2;
    let use_card_borders = needed_bordered_h <= area.height.saturating_sub(2);
    let card_h = if use_card_borders {
        bordered_card_h
    } else {
        compact_card_h
    };

    let popup_width = area.width.saturating_sub(4).clamp(38, 74).min(area.width);
    let ideal_height = 2 + 1 + rows_count * card_h + 2;
    let popup_height = ideal_height.min(area.height.saturating_sub(1).max(1));
    let popup_area = centered_modal_rect(area, popup_width, popup_height);

    let mut card_rects = Vec::with_capacity(modal.options.len());
    if popup_area.width > 2 && popup_area.height > 2 {
        let inner = Rect::new(
            popup_area.x + 1,
            popup_area.y + 1,
            popup_area.width - 2,
            popup_area.height - 2,
        );
        if inner.height >= 3 {
            let footer_rows = if inner.height >= 5 { 2 } else { 1 };
            let grid_y = inner.y + 1;
            let grid_h = inner.height.saturating_sub(1 + footer_rows);
            if grid_h > 0 {
                let grid_area = Rect::new(inner.x, grid_y, inner.width, grid_h);
                let row_constraints =
                    vec![Constraint::Ratio(1, rows_count as u32); rows_count as usize];
                let row_rects = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints(row_constraints)
                    .split(grid_area);
                for (r_idx, row_rect) in row_rects.iter().enumerate() {
                    let col_rects = Layout::default()
                        .direction(Direction::Horizontal)
                        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                        .split(*row_rect);
                    for (c_idx, col_rect) in col_rects.iter().enumerate() {
                        let opt_idx = r_idx * 2 + c_idx;
                        if opt_idx < modal.options.len() {
                            card_rects.push(*col_rect);
                        }
                    }
                }
            }
        }
    }

    Some((
        PinModalGeometry {
            popup_area,
            card_rects,
        },
        use_card_borders,
    ))
}

fn style_ascii_preview_line(line: &str, selected: bool, theme: &ThemePalette) -> Line<'static> {
    let base_style = if selected {
        theme_text_style(theme)
    } else {
        Style::default().fg(theme.muted)
    };
    let mut spans = Vec::new();
    let mut rest = line;
    while !rest.is_empty() {
        let next_new = rest.find("NEW").map(|pos| (pos, true));
        let next_stg = rest.find("STG").map(|pos| (pos, false));
        let next_hit = match (next_new, next_stg) {
            (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let Some((pos, is_new)) = next_hit else {
            spans.push(Span::styled(rest.to_string(), base_style));
            break;
        };
        if pos > 0 {
            spans.push(Span::styled(
                rest[..pos].to_string(),
                base_style,
            ));
        }
        if is_new {
            spans.push(Span::styled(
                "NEW".to_string(),
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            spans.push(Span::styled(
                "STG".to_string(),
                Style::default().fg(theme.user_accent),
            ));
        }
        rest = &rest[pos + 3..];
    }
    Line::from(spans)
}

fn render_option_card(
    f: &mut Frame,
    area: Rect,
    opt: &PinSlotOption,
    selected: bool,
    bordered: bool,
    theme: &ThemePalette,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let content_area = if bordered {
        let block = rounded_block(theme, selected);
        let inner = block.inner(area);
        f.render_widget(block, area);
        inner
    } else {
        area
    };

    if content_area.width == 0 || content_area.height == 0 {
        return;
    }

    let bg = if selected {
        theme.selection_bg
    } else {
        Color::Reset
    };
    let with_bg = |s: Style| if selected { s.bg(bg) } else { s };
    let width = content_area.width as usize;

    let marker_span = if selected {
        Span::styled("▌ ", with_bg(Style::default().fg(theme.selection_bar)))
    } else {
        Span::raw("  ")
    };
    let pin_badge = opt.pin_badge();
    let pin_badge_w = display_width(&pin_badge);
    let stage_badge = "Stage";
    let stage_badge_w = display_width(stage_badge);

    let title_budget = width.saturating_sub(2 + pin_badge_w + 1);
    let title_text = truncate_single_line(opt.concise_title(), title_budget);
    let title_w = display_width(&title_text);
    let used = 2 + pin_badge_w + 1 + title_w;

    let title_style = with_bg(if selected {
        Style::default()
            .fg(theme.selection_fg)
            .add_modifier(Modifier::BOLD)
    } else {
        theme_text_style(theme)
    });
    let pin_style = with_bg(
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    );
    let stage_style = with_bg(
        Style::default()
            .fg(theme.user_accent)
            .add_modifier(Modifier::BOLD),
    );

    let mut header_spans = vec![
        marker_span,
        Span::styled(pin_badge, pin_style),
        Span::styled(" ", with_bg(Style::default())),
        Span::styled(title_text, title_style),
    ];
    if width > used + stage_badge_w {
        let gap = width.saturating_sub(used + stage_badge_w);
        if gap > 0 {
            header_spans.push(Span::styled(" ".repeat(gap), with_bg(Style::default())));
        }
        header_spans.push(Span::styled(stage_badge, stage_style));
    } else if selected && width > used {
        header_spans.push(Span::styled(
            " ".repeat(width - used),
            with_bg(Style::default()),
        ));
    }

    let mut lines = vec![Line::from(header_spans)];
    let max_preview = content_area.height.saturating_sub(1) as usize;
    for raw in opt.ascii_preview.iter().take(max_preview) {
        lines.push(style_ascii_preview_line(raw, selected, theme));
    }

    f.render_widget(Paragraph::new(lines), content_area);
}

pub(super) fn render_pin_slot_picker_modal(
    f: &mut Frame,
    area: Rect,
    modal: &PinSlotPickerModal,
    theme: &ThemePalette,
) {
    let Some((geom, use_card_borders)) = pin_slot_picker_layout(area, modal) else {
        return;
    };
    let popup_area = geom.popup_area;

    f.render_widget(Clear, popup_area);
    let block = rounded_block(theme, true).title(" 📌 Pin Pane Layout ");
    let inner = block.inner(popup_area);
    f.render_widget(block, popup_area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let target_budget = inner.width.saturating_sub(10) as usize;
    let target_label = truncate_single_line(&modal.target_title, target_budget);
    let header_line = Line::from(vec![
        Span::styled(" Pinning: ", Style::default().fg(theme.muted)),
        Span::styled(
            target_label,
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
    ]);
    f.render_widget(
        Paragraph::new(header_line),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );

    if inner.height < 3 {
        return;
    }

    let footer_rows = if inner.height >= 5 { 2 } else { 1 };
    for (opt_idx, card_rect) in geom.card_rects.iter().enumerate() {
        if let Some(opt) = modal.options.get(opt_idx) {
            render_option_card(
                f,
                *card_rect,
                opt,
                opt_idx == modal.selected_index,
                use_card_borders,
                theme,
            );
        }
    }

    if footer_rows == 2 {
        let desc = modal
            .selected_option()
            .map(|o| truncate_single_line(&format!(" {}", o.description), inner.width as usize))
            .unwrap_or_default();
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                desc,
                theme_text_style(theme),
            ))),
            Rect::new(inner.x, inner.y + inner.height - 2, inner.width, 1),
        );
    }

    let hint_text = if modal.options.len() <= 2 {
        " 1-2 · ←/→/Tab · Enter Pin · Esc/q Cancel"
    } else {
        " 1-4 · ↑↓←→/Tab · Enter Pin · Esc/q Cancel"
    };
    let footer = truncate_single_line(hint_text, inner.width as usize);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            footer,
            Style::default().fg(theme.muted),
        ))),
        Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_ascii_preview_line_highlights_stg_before_new() {
        let theme = ThemePalette::default();
        let line = style_ascii_preview_line("│ STG  │ NEW  │", true, &theme);
        let stg_span = line
            .spans
            .iter()
            .find(|s| s.content == "STG")
            .expect("STG span present");
        let new_span = line
            .spans
            .iter()
            .find(|s| s.content == "NEW")
            .expect("NEW span present");
        assert_eq!(stg_span.style.fg, Some(theme.user_accent));
        assert_eq!(new_span.style.fg, Some(theme.accent));
        assert!(new_span.style.add_modifier.contains(Modifier::BOLD));

        let rev = style_ascii_preview_line("│ NEW  │ STG  │", false, &theme);
        let rev_stg = rev
            .spans
            .iter()
            .find(|s| s.content == "STG")
            .expect("STG span present");
        let rev_new = rev
            .spans
            .iter()
            .find(|s| s.content == "NEW")
            .expect("NEW span present");
        assert_eq!(rev_stg.style.fg, Some(theme.user_accent));
        assert_eq!(rev_new.style.fg, Some(theme.accent));
    }
}
