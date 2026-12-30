use grein_core::{ReviewItemKind, ReviewItemPriority};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::app::tower_inbox::TowerInboxRow;
use crate::app::tower_rows::{TowerFilter, TowerHitRow, TowerSnapshot};
use crate::theme::ThemePalette;

use super::chrome::{display_width, truncate_line_spans_to_width, truncate_single_line};
use super::layout::theme_text_style;
use super::tower_pane::{
    format_tower_row_line, pad_text, push_padded_spans, selection_row_style, ColumnLayout,
};

pub(super) const INBOX_BOTTOM_LEGEND: &str = " o open · a ack · x dismiss · Enter jump";

fn kind_badge_color(kind: ReviewItemKind, theme: &ThemePalette) -> Color {
    match kind {
        ReviewItemKind::Blocker => theme.error,
        ReviewItemKind::Decision => theme.warning,
        ReviewItemKind::Pr => theme.accent,
        ReviewItemKind::Artifact => theme.accent_secondary,
    }
}

fn priority_badge_color(priority: ReviewItemPriority, theme: &ThemePalette) -> Color {
    match priority {
        ReviewItemPriority::Critical => theme.error,
        ReviewItemPriority::High => theme.warning,
        ReviewItemPriority::Normal | ReviewItemPriority::Low => theme.muted,
    }
}

pub(super) fn push_inbox_summary_pill(
    spans: &mut Vec<Span<'static>>,
    inbox_count: usize,
    theme: &ThemePalette,
) {
    let style = if inbox_count > 0 {
        Style::default()
            .fg(theme.accent_secondary)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.muted)
    };
    spans.push(Span::styled(" · ", Style::default().fg(theme.muted)));
    spans.push(Span::styled(format!("{inbox_count} inbox"), style));
}

fn build_inbox_title_spans(
    row: &TowerInboxRow,
    selected: bool,
    sel_style: Style,
    theme: &ThemePalette,
) -> Vec<Span<'static>> {
    let muted = if selected {
        sel_style
    } else {
        Style::default().fg(theme.muted)
    };
    let text_style = if selected {
        sel_style.add_modifier(Modifier::BOLD)
    } else {
        theme_text_style(theme)
    };
    let kind_style = if selected {
        sel_style.add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(kind_badge_color(row.kind, theme))
            .add_modifier(Modifier::BOLD)
    };

    let mut spans = vec![Span::styled(format!("{} ", row.kind_badge()), kind_style)];
    if let Some(prio) = row.priority_badge() {
        let prio_style = if selected {
            sel_style.add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(priority_badge_color(row.priority, theme))
                .add_modifier(Modifier::BOLD)
        };
        spans.push(Span::styled(format!("{prio} "), prio_style));
    }
    spans.push(Span::styled(row.title.clone(), text_style));
    if let Some(ref agent) = row.source_agent {
        spans.push(Span::styled(format!(" · {agent}"), muted));
    }
    spans
}

fn push_inbox_trailing_columns(
    spans: &mut Vec<Span<'static>>,
    row: &TowerInboxRow,
    cols: &ColumnLayout,
    selected: bool,
    sel_style: Style,
    theme: &ThemePalette,
) {
    let base_pad = if selected {
        sel_style
    } else {
        Style::default()
    };
    let muted = if selected {
        sel_style
    } else {
        Style::default().fg(theme.muted)
    };
    for opt_w in [cols.sub_w, cols.diff_w, cols.burn_w].into_iter().flatten() {
        spans.push(Span::styled("  ", base_pad));
        spans.push(Span::styled(pad_text("-", opt_w), muted));
    }
    if let Some(action_w) = cols.action_w {
        spans.push(Span::styled("  ", base_pad));
        let action_label = if row.target.is_some() {
            "o/a/x review"
        } else {
            "a ack / x dis"
        };
        let style = if selected {
            sel_style
        } else {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        };
        spans.push(Span::styled(pad_text(action_label, action_w), style));
    }
}

pub(super) fn format_inbox_row_line(
    row: &TowerInboxRow,
    cols: &ColumnLayout,
    selected: bool,
    width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let sel_style = selection_row_style(theme);
    let base_pad = if selected {
        sel_style
    } else {
        Style::default()
    };
    let gutter = if selected { "▸ " } else { "  " };
    let gutter_style = if selected {
        sel_style.add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(kind_badge_color(row.kind, theme))
            .add_modifier(Modifier::BOLD)
    };

    let title_spans = build_inbox_title_spans(row, selected, sel_style, theme);
    let mut spans = vec![Span::styled(gutter, gutter_style)];
    push_padded_spans(&mut spans, title_spans, cols.thread_w, base_pad);
    spans.push(Span::styled("  ", base_pad));

    let phase_style = if selected {
        sel_style.add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(priority_badge_color(row.priority, theme))
    };
    spans.push(Span::styled(
        pad_text(&format!("inbox: {}", row.status_label()), cols.phase_w),
        phase_style,
    ));
    push_inbox_trailing_columns(&mut spans, row, cols, selected, sel_style, theme);

    let mut line = truncate_line_spans_to_width(Line::from(spans), width);
    if selected {
        line = line.style(sel_style);
        let pad = width.saturating_sub(line.width());
        if pad > 0 {
            line.spans.push(Span::styled(" ".repeat(pad), sel_style));
        }
    }
    line
}

fn build_inbox_preview_line(
    row: &TowerInboxRow,
    width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let muted = Style::default().fg(theme.muted);
    let mut spans = vec![
        Span::raw(" "),
        Span::styled(
            format!("{} ", row.kind_badge()),
            Style::default()
                .fg(kind_badge_color(row.kind, theme))
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(prio) = row.priority_badge() {
        spans.push(Span::styled(
            format!("{prio} "),
            Style::default()
                .fg(priority_badge_color(row.priority, theme))
                .add_modifier(Modifier::BOLD),
        ));
    }
    spans.push(Span::styled(row.title.clone(), theme_text_style(theme)));
    let detail_raw = row
        .target
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let s = row.summary.trim();
            (!s.is_empty()).then_some(s)
        });
    if let Some(detail) = detail_raw {
        let used: usize = spans.iter().map(|s| display_width(&s.content)).sum();
        let budget = width.saturating_sub(used + 3);
        if budget > 0 {
            spans.push(Span::styled(" · ", muted));
            spans.push(Span::styled(truncate_single_line(detail, budget), muted));
        }
    }
    truncate_line_spans_to_width(Line::from(spans), width)
}

pub(super) fn render_inbox_bottom_strip(
    f: &mut Frame,
    area: Rect,
    row: &TowerInboxRow,
    theme: &ThemePalette,
) {
    let width = area.width as usize;
    let line1 = build_inbox_preview_line(row, width, theme);
    let line2 = Line::from(Span::styled(
        truncate_single_line(INBOX_BOTTOM_LEGEND, width),
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    ));
    let lines = if area.height >= 2 {
        vec![line1, line2]
    } else {
        vec![line2]
    };
    f.render_widget(Paragraph::new(lines), area);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_tower_table(
    f: &mut Frame,
    table_area: Rect,
    snapshot: &TowerSnapshot,
    filter: TowerFilter,
    cols: &ColumnLayout,
    selected_idx: Option<usize>,
    scroll_y: usize,
    width: usize,
    theme: &ThemePalette,
) -> Vec<TowerHitRow> {
    let mut hit_map = Vec::new();
    let total = snapshot.visible_len();
    if total == 0 {
        let empty_msg = match filter {
            TowerFilter::Recent => "  No recent activity in the last 30m (press f for All).",
            TowerFilter::All => "  No threads or inbox items in current scope.",
            TowerFilter::Attention => "  No threads or inbox items require attention.",
            TowerFilter::Active => "  No active threads running.",
            TowerFilter::Inbox => "  Review inbox is empty.",
        };
        f.render_widget(
            Paragraph::new(vec![
                Line::raw(""),
                Line::from(Span::styled(empty_msg, Style::default().fg(theme.muted))),
            ]),
            table_area,
        );
        return hit_map;
    }

    let viewport_h = table_area.height as usize;
    let start = scroll_y.min(total);
    let end = start.saturating_add(viewport_h).min(total);
    let mut table_lines = Vec::with_capacity(end.saturating_sub(start));
    for (offset, abs_idx) in (start..end).enumerate() {
        let is_selected = selected_idx == Some(abs_idx);
        let screen_y = table_area.y + offset as u16;
        if let Some(inbox) = snapshot.inbox_row_at(abs_idx) {
            table_lines.push(format_inbox_row_line(
                inbox,
                cols,
                is_selected,
                width,
                theme,
            ));
            hit_map.push(TowerHitRow::inbox(screen_y, inbox.item_id.clone()));
        } else if let Some(row) = snapshot.thread_row_at(abs_idx) {
            table_lines.push(format_tower_row_line(row, cols, is_selected, width, theme));
            hit_map.push(TowerHitRow::thread(screen_y, row.thread_id.clone()));
        }
    }
    f.render_widget(Paragraph::new(table_lines), table_area);
    hit_map
}
