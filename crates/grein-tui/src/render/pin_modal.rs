use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;

use crate::split::{PinSlotOption, PinSlotPickerModal};
use crate::theme::ThemePalette;

use super::chrome::truncate_single_line;
use super::layout::{rounded_block, themed_border_style};

fn style_ascii_preview_line(line: &str, selected: bool, theme: &ThemePalette) -> Line<'static> {
    let base_fg = if selected { theme.text } else { theme.muted };
    let mut spans = Vec::new();
    let mut rest = line;
    while !rest.is_empty() {
        if let Some(pos) = rest.find("NEW") {
            if pos > 0 {
                spans.push(Span::styled(
                    rest[..pos].to_string(),
                    Style::default().fg(base_fg),
                ));
            }
            spans.push(Span::styled(
                "NEW".to_string(),
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ));
            rest = &rest[pos + 3..];
        } else if let Some(pos) = rest.find("STG") {
            if pos > 0 {
                spans.push(Span::styled(
                    rest[..pos].to_string(),
                    Style::default().fg(base_fg),
                ));
            }
            spans.push(Span::styled(
                "STG".to_string(),
                Style::default().fg(theme.user_accent),
            ));
            rest = &rest[pos + 3..];
        } else {
            spans.push(Span::styled(rest.to_string(), Style::default().fg(base_fg)));
            break;
        }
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
        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(themed_border_style(theme, selected));
        if theme.panel_bg != Color::Reset {
            block = block.style(Style::default().bg(theme.panel_bg).fg(theme.text));
        }
        let inner = block.inner(area);
        f.render_widget(block, area);
        inner
    } else {
        area
    };

    if content_area.width == 0 || content_area.height == 0 {
        return;
    }

    let marker = if selected { "▸ " } else { "  " };
    let header_text = truncate_single_line(
        &format!("{marker}[{}] {}", opt.digit, opt.title),
        content_area.width as usize,
    );
    let header_style = if selected {
        Style::default()
            .fg(theme.selection_fg)
            .bg(theme.selection_bg)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.text)
    };

    let mut lines = vec![Line::from(Span::styled(header_text, header_style))];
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
    if area.width < 12 || area.height < 8 || modal.options.is_empty() {
        return;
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
    let popup_x = area.x + area.width.saturating_sub(popup_width) / 2;
    let popup_y = area.y + area.height.saturating_sub(popup_height) / 2;
    let popup_area = Rect::new(popup_x, popup_y, popup_width, popup_height);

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
    let grid_y = inner.y + 1;
    let grid_h = inner.height.saturating_sub(1 + footer_rows);
    if grid_h > 0 {
        let grid_area = Rect::new(inner.x, grid_y, inner.width, grid_h);
        let row_constraints = vec![Constraint::Ratio(1, rows_count as u32); rows_count as usize];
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
                if let Some(opt) = modal.options.get(opt_idx) {
                    render_option_card(
                        f,
                        *col_rect,
                        opt,
                        opt_idx == modal.selected_index,
                        use_card_borders,
                        theme,
                    );
                }
            }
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
                Style::default().fg(theme.text),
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
