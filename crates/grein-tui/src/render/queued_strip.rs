use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use ratatui::Frame;

use crate::app::AppState;
use crate::engine_port::QueuedTurnSummary;
use crate::theme::ThemePalette;

use super::chrome::{display_width, truncate_single_line};
use super::layout::{contrast_fg_for_bg, theme_text_style};

pub const MAX_VISIBLE_QUEUED_ITEMS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedStripItemHit {
    pub queue_id: String,
    pub rect: Rect,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QueuedStripHitMap {
    pub thread_id: String,
    pub area: Rect,
    pub resume_rect: Option<Rect>,
    pub items: Vec<QueuedStripItemHit>,
}

pub fn queued_strip_height_for_thread(
    state: &AppState,
    thread_id: &str,
    composer_hidden: bool,
) -> u16 {
    if composer_hidden {
        return 0;
    }
    let count = state
        .thread_store
        .thread_queued_turns
        .get(thread_id)
        .map_or(0, Vec::len);
    if count == 0 {
        return 0;
    }
    let visible = count.min(MAX_VISIBLE_QUEUED_ITEMS) as u16;
    let overflow = u16::from(count > MAX_VISIBLE_QUEUED_ITEMS);
    1 + visible + overflow
}

pub fn queued_strip_height(state: &AppState, composer_hidden: bool) -> u16 {
    queued_strip_height_for_thread(state, state.active_thread_id(), composer_hidden)
}

fn build_header_line(
    count: usize,
    paused: bool,
    inner: Rect,
    theme: &ThemePalette,
) -> (Line<'static>, Option<Rect>) {
    let max_w = inner.width as usize;
    if paused {
        let pill_text = " [Resume] ";
        let pill_w = display_width(pill_text);
        let prefix = "⏸ ";
        let prefix_w = display_width(prefix);
        let full_label = format!("Queued ({count} · paused — click/Up to edit · /:resume-queue)");
        let mid_label = format!("Queued ({count} · paused — click/Up to edit)");
        let short_label = format!("Queued ({count} · paused)");
        let show_pill = max_w >= prefix_w + 8 + pill_w;
        let label_budget = if show_pill {
            max_w.saturating_sub(prefix_w + pill_w + 1)
        } else {
            max_w.saturating_sub(prefix_w)
        };
        let label = if display_width(&full_label) <= label_budget {
            full_label
        } else if display_width(&mid_label) <= label_budget {
            mid_label
        } else if display_width(&short_label) <= label_budget {
            short_label
        } else {
            truncate_single_line(&short_label, label_budget.max(4))
        };
        let label_w = display_width(&label);
        let mut spans = vec![
            Span::styled(
                prefix,
                Style::default()
                    .fg(theme.warning)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                label,
                Style::default()
                    .fg(theme.warning)
                    .add_modifier(Modifier::BOLD),
            ),
        ];
        let resume_rect = if show_pill {
            let pill_x = inner.x + (prefix_w + label_w + 1) as u16;
            let pill_rect = Rect::new(pill_x, inner.y, pill_w as u16, 1).intersection(inner);
            let mut pill_style = Style::default()
                .fg(contrast_fg_for_bg(theme.accent, theme))
                .add_modifier(Modifier::BOLD);
            if theme.accent != Color::Reset {
                pill_style = pill_style.bg(theme.accent);
            }
            spans.push(Span::raw(" "));
            spans.push(Span::styled(pill_text, pill_style));
            (pill_rect.width > 0).then_some(pill_rect)
        } else {
            None
        };
        (Line::from(spans), resume_rect)
    } else {
        let prefix = "▸ ";
        let prefix_w = display_width(prefix);
        let full_label = format!("Queued ({count}) — click/Up to edit");
        let short_label = format!("Queued ({count})");
        let budget = max_w.saturating_sub(prefix_w);
        let label = if display_width(&full_label) <= budget {
            full_label
        } else {
            truncate_single_line(&short_label, budget.max(4))
        };
        let line = Line::from(vec![
            Span::styled(
                prefix,
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                label,
                theme_text_style(theme).add_modifier(Modifier::BOLD),
            ),
        ]);
        (line, None)
    }
}

fn build_queued_item_line(
    index_one_based: usize,
    item: &QueuedTurnSummary,
    max_width: usize,
    is_editing: bool,
    theme: &ThemePalette,
) -> Line<'static> {
    let idx_str = format!("  [{index_one_based}] ");
    let att_str = if item.attachment_count == 1 {
        "[1 img] ".to_string()
    } else if item.attachment_count > 1 {
        format!("[{} imgs] ", item.attachment_count)
    } else {
        String::new()
    };
    let cue = if is_editing { "  ✎ editing" } else { "  ✎" };
    let fixed_w = display_width(&idx_str) + display_width(&att_str) + display_width(cue);
    let show_cue = max_width > fixed_w + 6;
    let body_budget = if show_cue {
        max_width.saturating_sub(fixed_w).max(4)
    } else {
        max_width
            .saturating_sub(display_width(&idx_str) + display_width(&att_str))
            .max(4)
    };
    let raw_body = if item.content.trim().is_empty() && item.attachment_count > 0 {
        "(image attachment)"
    } else {
        item.content.as_str()
    };
    let preview = truncate_single_line(raw_body, body_budget);

    let idx_style = if is_editing {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.accent)
    };
    let body_style = if is_editing {
        Style::default().fg(theme.accent)
    } else {
        theme_text_style(theme)
    };
    let cue_style = if is_editing {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.muted)
    };

    let mut spans = vec![Span::styled(idx_str, idx_style)];
    if !att_str.is_empty() {
        spans.push(Span::styled(
            att_str,
            Style::default().fg(theme.accent_secondary),
        ));
    }
    spans.push(Span::styled(preview, body_style));
    if show_cue {
        spans.push(Span::styled(cue, cue_style));
    }
    Line::from(spans)
}

pub(super) fn render_queued_strip_with_theme(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    thread_id: &str,
    theme: &ThemePalette,
) -> Option<QueuedStripHitMap> {
    if area.width == 0 || area.height == 0 {
        return None;
    }
    let items = state
        .thread_store
        .thread_queued_turns
        .get(thread_id)
        .filter(|v| !v.is_empty())?;
    let paused = state.thread_store.thread_queue_paused.contains(thread_id);

    if theme.panel_bg != Color::Reset {
        frame.render_widget(
            Block::default().style(Style::default().bg(theme.panel_bg)),
            area,
        );
    }

    let inner = if area.width > 2 {
        Rect::new(area.x + 1, area.y, area.width - 1, area.height)
    } else {
        area
    };
    let max_width = inner.width as usize;

    let mut lines = Vec::with_capacity(area.height as usize);
    let (header_line, resume_rect) = build_header_line(items.len(), paused, inner, theme);
    lines.push(header_line);

    let avail_item_rows = inner.height.saturating_sub(1) as usize;
    let has_overflow = items.len() > MAX_VISIBLE_QUEUED_ITEMS && avail_item_rows >= 2;
    let visible_cap = if has_overflow {
        (avail_item_rows - 1).min(MAX_VISIBLE_QUEUED_ITEMS)
    } else {
        avail_item_rows.min(MAX_VISIBLE_QUEUED_ITEMS)
    };

    let mut hit_items = Vec::with_capacity(visible_cap);
    for (idx, item) in items.iter().take(visible_cap).enumerate() {
        let row_y = inner.y + 1 + idx as u16;
        let is_editing = state
            .composer
            .editing_queued
            .as_ref()
            .is_some_and(|e| e.thread_id == thread_id && e.queue_id == item.queue_id);
        lines.push(build_queued_item_line(
            idx + 1,
            item,
            max_width,
            is_editing,
            theme,
        ));
        hit_items.push(QueuedStripItemHit {
            queue_id: item.queue_id.clone(),
            rect: Rect::new(area.x, row_y, area.width, 1),
        });
    }

    if items.len() > visible_cap && lines.len() < inner.height as usize {
        let remaining = items.len() - visible_cap;
        lines.push(Line::from(Span::styled(
            format!("  … +{remaining} more queued"),
            Style::default().fg(theme.muted),
        )));
    }

    frame.render_widget(Paragraph::new(lines), inner);

    Some(QueuedStripHitMap {
        thread_id: thread_id.to_string(),
        area,
        resume_rect,
        items: hit_items,
    })
}

#[cfg(test)]
#[path = "queued_strip_tests.rs"]
mod tests;
