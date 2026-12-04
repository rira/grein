use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

use crate::app::PendingPermission;
use crate::theme::ThemePalette;

const FOOTER_HINTS: &str = "[y] Allow once · [a] Always · [t] Thread · [n] Deny";

fn wrapped_line_rows(line: &Line<'_>, inner_width: usize) -> usize {
    if inner_width == 0 {
        return 1;
    }
    let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
    if text.is_empty() {
        return 1;
    }
    text.split('\n')
        .map(|segment| segment.chars().count().max(1).div_ceil(inner_width))
        .sum::<usize>()
        .max(1)
}

pub(super) fn render_permission_modal(
    f: &mut Frame,
    area: Rect,
    perm: &PendingPermission,
    queued_after_active: usize,
    theme: &ThemePalette,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let popup_width = area.width.saturating_sub(6).clamp(24, 72).min(area.width);
    let inner_width = popup_width.saturating_sub(2).max(1) as usize;
    let total = 1 + queued_after_active;
    let title = if total > 1 {
        format!(" Permission Required (1/{total}) ")
    } else {
        " Permission Required ".to_string()
    };

    let mut lines = Vec::new();
    if let Some(tool) = perm
        .tool_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(Line::from(vec![
            Span::styled(
                "Tool: ",
                Style::default()
                    .fg(theme.muted)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                tool.to_string(),
                Style::default()
                    .fg(theme.warning)
                    .add_modifier(Modifier::BOLD),
            ),
        ]));
    }

    for desc_line in perm.description.lines() {
        lines.push(Line::from(Span::styled(
            desc_line.to_string(),
            Style::default().fg(theme.text),
        )));
    }
    if perm.description.is_empty() {
        lines.push(Line::raw(""));
    }

    if !perm.options.is_empty() {
        lines.push(Line::raw(""));
        let selected = perm.selected_idx.min(perm.options.len() - 1);
        for (idx, opt) in perm.options.iter().enumerate() {
            let num = idx + 1;
            let is_selected = idx == selected;
            let label = if opt.name.trim().is_empty() {
                opt.option_id.as_str()
            } else {
                opt.name.as_str()
            };
            let kind_suffix = if opt.kind.trim().is_empty() {
                String::new()
            } else {
                format!(" ({})", opt.kind)
            };
            if is_selected {
                let bg = theme.selection_bg;
                lines.push(Line::from(vec![
                    Span::styled("▌ ", Style::default().fg(theme.selection_bar).bg(bg)),
                    Span::styled(
                        format!("{num}. {label}"),
                        Style::default()
                            .fg(theme.selection_fg)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(kind_suffix, Style::default().fg(theme.muted).bg(bg)),
                ]));
            } else {
                lines.push(Line::from(vec![
                    Span::raw("  "),
                    Span::styled(format!("{num}. {label}"), Style::default().fg(theme.text)),
                    Span::styled(kind_suffix, Style::default().fg(theme.muted)),
                ]));
            }
        }
    }

    lines.push(Line::raw(""));
    lines.push(Line::from(Span::styled(
        FOOTER_HINTS,
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    )));

    let content_rows: usize = lines
        .iter()
        .map(|line| wrapped_line_rows(line, inner_width))
        .sum();
    let popup_height = ((content_rows + 2) as u16)
        .max(5)
        .min(area.height.max(1));
    let popup_x = area.x + area.width.saturating_sub(popup_width) / 2;
    let popup_y = area.y + area.height.saturating_sub(popup_height) / 2;
    let popup_area = Rect::new(popup_x, popup_y, popup_width, popup_height);

    f.render_widget(Clear, popup_area);
    let mut popup_block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        );
    if theme.panel_bg != Color::Reset {
        popup_block = popup_block.style(Style::default().bg(theme.panel_bg).fg(theme.text));
    }

    let popup_widget = Paragraph::new(lines)
        .block(popup_block)
        .wrap(Wrap { trim: false });
    f.render_widget(popup_widget, popup_area);
}
