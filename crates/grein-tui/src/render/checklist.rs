use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use ratatui::Frame;

use crate::app::{ActiveToolActivity, AppState};
use crate::engine_port::{PlanEntry, PlanEntryStatus};
use crate::runner::now_epoch_ms;
use crate::theme::ThemePalette;

use super::chrome::{format_elapsed_ms, truncate_single_line, SPINNER_FRAMES};

const MAX_VISIBLE_PLAN_STEPS: usize = 6;

pub fn plan_strip_height(state: &AppState, composer_hidden: bool) -> u16 {
    if composer_hidden {
        return 0;
    }
    let active_id = state.active_thread_id();
    let plan = state
        .thread_plans
        .get(active_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let tools = state
        .thread_active_tools
        .get(active_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if plan.is_empty() && tools.is_empty() {
        return 0;
    }
    if plan.is_empty() {
        return 1;
    }
    let tool_rows = u16::from(!tools.is_empty());
    let summary_rows = 1u16;
    let collapsed = state
        .thread_plan_collapsed
        .get(active_id)
        .copied()
        .unwrap_or(false);
    let tree_rows = if collapsed {
        0
    } else {
        let visible = plan.len().min(MAX_VISIBLE_PLAN_STEPS) as u16;
        let overflow = u16::from(plan.len() > MAX_VISIBLE_PLAN_STEPS);
        visible + overflow
    };
    tool_rows + summary_rows + tree_rows
}

fn build_active_tool_line(
    tools: &[ActiveToolActivity],
    spin: &str,
    has_plan: bool,
    now_ms: u64,
    max_width: usize,
    theme: &ThemePalette,
) -> Option<Line<'static>> {
    let tool = tools.last()?;
    let raw_label = tool
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(tool.tool_name.as_str());
    let extra = tools.len().saturating_sub(1);
    let elapsed = format_elapsed_ms(tool.started_at_ms, now_ms);
    let suffix = if extra > 0 {
        format!(" (+{extra}) · {elapsed}  (ctrl+o to expand)")
    } else {
        format!(" · {elapsed}  (ctrl+o to expand)")
    };
    let prefix_glyph = if has_plan { "● " } else { spin };
    let glyph_spacer = if has_plan { "" } else { " " };
    let fixed_len = prefix_glyph.chars().count()
        + glyph_spacer.chars().count()
        + "Running ()".len()
        + suffix.chars().count();
    let label_budget = max_width.saturating_sub(fixed_len).max(4);
    let label = truncate_single_line(raw_label, label_budget);
    Some(Line::from(vec![
        Span::styled(
            format!("{prefix_glyph}{glyph_spacer}"),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("Running ({label})"), Style::default().fg(theme.text)),
        Span::styled(suffix, Style::default().fg(theme.muted)),
    ]))
}

fn build_plan_summary_line(
    plan: &[PlanEntry],
    tools: &[ActiveToolActivity],
    spin: &str,
    turn_started_ms: Option<u64>,
    now_ms: u64,
    max_width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let done = plan
        .iter()
        .filter(|e| e.status == PlanEntryStatus::Completed)
        .count();
    let total = plan.len();
    let has_active = plan.iter().any(|e| {
        matches!(
            e.status,
            PlanEntryStatus::InProgress | PlanEntryStatus::Pending
        )
    });
    let has_failed = plan.iter().any(|e| e.status == PlanEntryStatus::Failed);
    let (icon, icon_color) = if has_active || !tools.is_empty() {
        (spin, theme.warning)
    } else if has_failed {
        ("✖", theme.error)
    } else {
        ("✓", theme.success)
    };

    let raw_step = plan
        .iter()
        .find(|e| e.status == PlanEntryStatus::InProgress)
        .or_else(|| plan.iter().find(|e| e.status == PlanEntryStatus::Pending))
        .map(|e| e.content.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(if has_failed { "failed" } else { "done" });

    let elapsed_str = turn_started_ms
        .or_else(|| tools.first().map(|t| t.started_at_ms))
        .map(|started| format!(" {}", format_elapsed_ms(started, now_ms)))
        .unwrap_or_default();

    let count_part = format!("{done}/{total} steps · ");
    let hint = "  (ctrl+o)";
    let fixed_len = icon.chars().count()
        + 1
        + count_part.chars().count()
        + elapsed_str.chars().count()
        + hint.len();
    let step_budget = max_width.saturating_sub(fixed_len).max(4);
    let step_label = truncate_single_line(raw_step, step_budget);

    let mut spans = vec![
        Span::styled(
            format!("{icon} "),
            Style::default().fg(icon_color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            count_part,
            Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
        ),
        Span::styled(step_label, Style::default().fg(theme.text)),
    ];
    if !elapsed_str.is_empty() {
        spans.push(Span::styled(elapsed_str, Style::default().fg(theme.muted)));
    }
    spans.push(Span::styled(hint, Style::default().fg(theme.muted)));
    Line::from(spans)
}

fn visible_plan_window(plan: &[PlanEntry]) -> (usize, usize) {
    if plan.len() <= MAX_VISIBLE_PLAN_STEPS {
        return (0, plan.len());
    }
    let focus_idx = plan
        .iter()
        .position(|e| e.status == PlanEntryStatus::InProgress)
        .or_else(|| {
            plan.iter()
                .position(|e| e.status == PlanEntryStatus::Pending)
        })
        .unwrap_or(0);
    let start = focus_idx
        .saturating_sub(2)
        .min(plan.len() - MAX_VISIBLE_PLAN_STEPS);
    (start, start + MAX_VISIBLE_PLAN_STEPS)
}

fn build_plan_step_line(
    entry: &PlanEntry,
    max_width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let (prefix, prefix_style, text_style) = match entry.status {
        PlanEntryStatus::InProgress => (
            " └ ● ",
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        ),
        PlanEntryStatus::Completed => (
            "   ✓ ",
            Style::default().fg(theme.success),
            Style::default().fg(theme.muted),
        ),
        PlanEntryStatus::Pending => (
            "   ○ ",
            Style::default().fg(theme.muted),
            Style::default().fg(theme.muted),
        ),
        PlanEntryStatus::Failed => (
            "   ✖ ",
            Style::default().fg(theme.error),
            Style::default().fg(theme.error),
        ),
        PlanEntryStatus::Skipped => (
            "   – ",
            Style::default().fg(theme.muted),
            Style::default().fg(theme.muted),
        ),
    };
    let text_budget = max_width.saturating_sub(5).max(4);
    let content = truncate_single_line(&entry.content, text_budget);
    Line::from(vec![
        Span::styled(prefix, prefix_style),
        Span::styled(content, text_style),
    ])
}

pub fn render_plan_strip(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let active_id = state.active_thread_id();
    let plan = state
        .thread_plans
        .get(active_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let tools = state
        .thread_active_tools
        .get(active_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if plan.is_empty() && tools.is_empty() {
        return;
    }

    let theme = &state.theme_palette;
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
    let now_ms = now_epoch_ms();
    let spin = SPINNER_FRAMES[(state.tick_count as usize / 2) % SPINNER_FRAMES.len()];

    let mut lines = Vec::with_capacity(area.height as usize);
    if let Some(tool_line) =
        build_active_tool_line(tools, spin, !plan.is_empty(), now_ms, max_width, theme)
    {
        lines.push(tool_line);
    }

    if !plan.is_empty() {
        let turn_started_ms = state.thread_turn_started_ms.get(active_id).copied();
        lines.push(build_plan_summary_line(
            plan,
            tools,
            spin,
            turn_started_ms,
            now_ms,
            max_width,
            theme,
        ));
        let collapsed = state
            .thread_plan_collapsed
            .get(active_id)
            .copied()
            .unwrap_or(false);
        if !collapsed {
            let (start, end) = visible_plan_window(plan);
            for entry in &plan[start..end] {
                if lines.len() >= area.height as usize {
                    break;
                }
                lines.push(build_plan_step_line(entry, max_width, theme));
            }
            if plan.len() > MAX_VISIBLE_PLAN_STEPS && lines.len() < area.height as usize {
                let overflow = plan.len() - MAX_VISIBLE_PLAN_STEPS;
                lines.push(Line::from(Span::styled(
                    format!("   … +{overflow} more"),
                    Style::default().fg(theme.muted),
                )));
            }
        }
    }

    frame.render_widget(Paragraph::new(lines), inner);
}
