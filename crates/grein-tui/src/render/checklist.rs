use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use ratatui::Frame;

use crate::app::{ActiveToolActivity, AppState};
use crate::engine_port::{PlanEntry, PlanEntryStatus};
use crate::status::now_epoch_ms;
use crate::theme::ThemePalette;

use super::chrome::{display_width, format_elapsed_ms, truncate_single_line, SPINNER_FRAMES};
use super::layout::theme_text_style;
use super::live_phase::{format_elapsed_secs, resolve_live_thread_phase, LiveThreadPhase};

const MAX_VISIBLE_PLAN_STEPS: usize = 6;
const SHIMMER_WINDOW_CHARS: usize = 5;

fn active_thought_line<'a>(state: &'a AppState, active_id: &str) -> Option<&'a str> {
    state
        .thread_store
        .thread_thoughts
        .get(active_id)
        .and_then(|t| t.lines().rev().find(|l| !l.trim().is_empty()))
}

fn shimmer_text_spans(
    text: &str,
    tick_count: u64,
    base_style: Style,
    highlight_color: Color,
) -> Vec<Span<'static>> {
    let char_len = text.chars().count();
    if char_len == 0 {
        return Vec::new();
    }
    let cycle = char_len + 2;
    let start_char = (tick_count as usize) % cycle;
    let end_char = (start_char + SHIMMER_WINDOW_CHARS).min(char_len);
    if start_char >= char_len {
        return vec![Span::styled(text.to_string(), base_style)];
    }

    let mut byte_start = text.len();
    let mut byte_end = text.len();
    for (char_idx, (byte_idx, _)) in text.char_indices().enumerate() {
        if char_idx == start_char {
            byte_start = byte_idx;
        }
        if char_idx == end_char {
            byte_end = byte_idx;
            break;
        }
    }

    let mut spans = Vec::with_capacity(3);
    if byte_start > 0 {
        spans.push(Span::styled(text[..byte_start].to_string(), base_style));
    }
    if byte_start < byte_end {
        spans.push(Span::styled(
            text[byte_start..byte_end].to_string(),
            Style::default()
                .fg(highlight_color)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if byte_end < text.len() {
        spans.push(Span::styled(text[byte_end..].to_string(), base_style));
    }
    spans
}

fn is_high_priority_phase(phase: &LiveThreadPhase) -> bool {
    matches!(
        phase,
        LiveThreadPhase::Cancelling
            | LiveThreadPhase::PermissionRequired { .. }
            | LiveThreadPhase::Stalled { .. }
    )
}

pub fn plan_strip_height(state: &AppState, composer_hidden: bool) -> u16 {
    plan_strip_height_for_thread(state, state.active_thread_id(), composer_hidden)
}

pub fn plan_strip_height_for_thread(
    state: &AppState,
    thread_id: &str,
    composer_hidden: bool,
) -> u16 {
    if composer_hidden {
        return 0;
    }
    let plan = state
        .thread_store
        .thread_plans
        .get(thread_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let tools = state
        .thread_store
        .thread_active_tools
        .get(thread_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let has_active_thought = active_thought_line(state, thread_id).is_some();
    let phase = resolve_live_thread_phase(state, thread_id);
    if plan.is_empty() && tools.is_empty() && !has_active_thought && !phase.is_busy() {
        return 0;
    }
    if plan.is_empty() {
        return 1;
    }
    let header_rows = u16::from(!tools.is_empty() || is_high_priority_phase(&phase));
    let summary_rows = 1u16;
    let collapsed = state
        .thread_store
        .thread_plan_collapsed
        .get(thread_id)
        .copied()
        .unwrap_or(false);
    let tree_rows = if collapsed {
        0
    } else {
        let visible = plan.len().min(MAX_VISIBLE_PLAN_STEPS) as u16;
        let overflow = u16::from(plan.len() > MAX_VISIBLE_PLAN_STEPS);
        visible + overflow
    };
    header_rows + summary_rows + tree_rows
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
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("Running ({label})"), theme_text_style(theme)),
        Span::styled(suffix, Style::default().fg(theme.muted)),
    ]))
}

fn build_thinking_header_line(
    thought: &str,
    spin: &str,
    tick_count: u64,
    turn_started_ms: Option<u64>,
    now_ms: u64,
    max_width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let elapsed_str = turn_started_ms
        .map(|started| format!(" {}", format_elapsed_ms(started, now_ms)))
        .unwrap_or_default();
    let fixed_len = spin.chars().count() + 1 + elapsed_str.chars().count();
    let thought_budget = max_width.saturating_sub(fixed_len).max(4);
    let thought_label = truncate_single_line(thought, thought_budget);

    let mut spans = vec![Span::styled(
        format!("{spin} "),
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    )];
    spans.extend(shimmer_text_spans(
        &thought_label,
        tick_count,
        theme_text_style(theme),
        theme.accent,
    ));
    if !elapsed_str.is_empty() {
        spans.push(Span::styled(elapsed_str, Style::default().fg(theme.muted)));
    }
    Line::from(spans)
}

fn build_live_phase_strip_line(
    phase: &LiveThreadPhase,
    spin: &str,
    tick_count: u64,
    max_width: usize,
    theme: &ThemePalette,
) -> Option<Line<'static>> {
    match phase {
        LiveThreadPhase::Cancelling => Some(Line::from(vec![
            Span::styled(
                "⊘ ",
                Style::default()
                    .fg(theme.warning)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("Cancelling…", theme_text_style(theme)),
        ])),
        LiveThreadPhase::PermissionRequired { tool_name } => {
            let label = match tool_name {
                Some(t) => format!(
                    "Permission required: {}",
                    truncate_single_line(t, max_width.saturating_sub(24).max(8))
                ),
                None => "Permission required".to_string(),
            };
            Some(Line::from(vec![
                Span::styled(
                    "⚠ ",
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
            ]))
        }
        LiveThreadPhase::RunningTools {
            primary_name,
            summary,
            extra_count,
            elapsed_s,
            ..
        } => {
            let raw_label = summary
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(primary_name.as_str());
            let suffix = if *extra_count > 0 {
                format!(" (+{extra_count}) · {}", format_elapsed_secs(*elapsed_s))
            } else {
                format!(" · {}", format_elapsed_secs(*elapsed_s))
            };
            let fixed = spin.chars().count() + 1 + "Running ()".len() + suffix.chars().count();
            let label = truncate_single_line(raw_label, max_width.saturating_sub(fixed).max(4));
            Some(Line::from(vec![
                Span::styled(
                    format!("{spin} "),
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("Running ({label})"), theme_text_style(theme)),
                Span::styled(suffix, Style::default().fg(theme.muted)),
            ]))
        }
        LiveThreadPhase::RunningSubagents {
            count,
            primary_activity,
            elapsed_s,
        } => {
            let noun = if *count == 1 { "subagent" } else { "subagents" };
            let elapsed_str = format!(" · {}", format_elapsed_secs(*elapsed_s));
            let base = format!("{count} {noun}");
            let label = match primary_activity {
                Some(act) => {
                    let act_budget = max_width
                        .saturating_sub(2 + base.chars().count() + 3 + elapsed_str.chars().count())
                        .max(4);
                    format!("{base} · {}", truncate_single_line(act, act_budget))
                }
                None => base,
            };
            let mut spans = vec![Span::styled(
                "◈ ",
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            )];
            spans.extend(shimmer_text_spans(
                &label,
                tick_count,
                theme_text_style(theme),
                theme.accent,
            ));
            spans.push(Span::styled(elapsed_str, Style::default().fg(theme.muted)));
            Some(Line::from(spans))
        }
        LiveThreadPhase::Thinking { elapsed_s, .. }
        | LiveThreadPhase::Responding { elapsed_s }
        | LiveThreadPhase::Connecting { elapsed_s }
        | LiveThreadPhase::WaitingForModel { elapsed_s } => {
            let verb = if matches!(phase, LiveThreadPhase::Thinking { .. }) {
                "Thinking"
            } else if matches!(phase, LiveThreadPhase::Responding { .. }) {
                "Responding"
            } else if matches!(phase, LiveThreadPhase::Connecting { .. }) {
                "Connecting"
            } else {
                "Waiting for model"
            };
            let elapsed_str = format!(" · {}", format_elapsed_secs(*elapsed_s));
            let verb_budget = max_width
                .saturating_sub(spin.chars().count() + 1 + elapsed_str.chars().count())
                .max(4);
            let label = truncate_single_line(verb, verb_budget);
            let mut spans = vec![Span::styled(
                format!("{spin} "),
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            )];
            spans.extend(shimmer_text_spans(
                &label,
                tick_count,
                theme_text_style(theme),
                theme.accent,
            ));
            spans.push(Span::styled(elapsed_str, Style::default().fg(theme.muted)));
            Some(Line::from(spans))
        }
        LiveThreadPhase::Stalled { silent_s } => {
            let dur = super::live_phase::format_silent_duration(*silent_s);
            let full = format!("stalled · silent {dur}");
            let compact = format!("stalled {dur}");
            let budget = max_width.saturating_sub(2);
            let label = if budget >= display_width(&full) {
                full
            } else {
                truncate_single_line(&compact, budget)
            };
            Some(Line::from(vec![
                Span::styled(
                    "⚠ ",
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
            ]))
        }
        LiveThreadPhase::Error | LiveThreadPhase::Idle => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_plan_summary_line(
    plan: &[PlanEntry],
    tools: &[ActiveToolActivity],
    active_thought: Option<&str>,
    collapsed: bool,
    spin: &str,
    tick_count: u64,
    turn_started_ms: Option<u64>,
    now_ms: u64,
    max_width: usize,
    is_stalled: bool,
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
    let is_live = !is_stalled && (has_active || !tools.is_empty() || active_thought.is_some());
    let (icon, icon_color) = if is_stalled {
        ("⚠", theme.warning)
    } else if is_live {
        (spin, theme.accent)
    } else if has_failed {
        ("✗", theme.error)
    } else {
        ("✓", theme.success)
    };

    let raw_step = active_thought
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            plan.iter()
                .find(|e| e.status == PlanEntryStatus::InProgress)
                .or_else(|| plan.iter().find(|e| e.status == PlanEntryStatus::Pending))
                .map(|e| e.content.trim())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(if has_failed { "failed" } else { "done" });

    let elapsed_str = turn_started_ms
        .or_else(|| tools.first().map(|t| t.started_at_ms))
        .map(|started| format!(" {}", format_elapsed_ms(started, now_ms)))
        .unwrap_or_default();

    let count_part = format!("{done}/{total} steps · ");
    let hint = if collapsed { "  (ctrl+o)" } else { "" };
    let fixed_len = icon.chars().count()
        + 1
        + count_part.chars().count()
        + elapsed_str.chars().count()
        + hint.chars().count();
    let step_budget = max_width.saturating_sub(fixed_len).max(4);
    let step_label = truncate_single_line(raw_step, step_budget);

    let mut spans = vec![
        Span::styled(
            format!("{icon} "),
            Style::default().fg(icon_color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            count_part,
            theme_text_style(theme).add_modifier(Modifier::BOLD),
        ),
    ];
    if is_live {
        spans.extend(shimmer_text_spans(
            &step_label,
            tick_count,
            theme_text_style(theme),
            theme.accent,
        ));
    } else {
        spans.push(Span::styled(step_label, Style::default().fg(theme.muted)));
    }
    if !elapsed_str.is_empty() {
        spans.push(Span::styled(elapsed_str, Style::default().fg(theme.muted)));
    }
    if !hint.is_empty() {
        spans.push(Span::styled(hint, Style::default().fg(theme.muted)));
    }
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
    is_first_row: bool,
    max_width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let connector = if is_first_row { " └ " } else { "   " };
    let (glyph, glyph_style, text_style) = match entry.status {
        PlanEntryStatus::InProgress => (
            "● ",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        PlanEntryStatus::Completed => (
            "✓ ",
            Style::default().fg(theme.success),
            Style::default().fg(theme.muted),
        ),
        PlanEntryStatus::Pending => (
            "○ ",
            Style::default().fg(theme.muted),
            theme_text_style(theme),
        ),
        PlanEntryStatus::Failed => (
            "✗ ",
            Style::default().fg(theme.error),
            Style::default().fg(theme.error),
        ),
        PlanEntryStatus::Skipped => (
            "– ",
            Style::default().fg(theme.muted),
            Style::default().fg(theme.muted),
        ),
    };
    let text_budget = max_width.saturating_sub(5).max(4);
    let content = truncate_single_line(&entry.content, text_budget);
    Line::from(vec![
        Span::styled(connector, Style::default().fg(theme.muted)),
        Span::styled(glyph, glyph_style),
        Span::styled(content, text_style),
    ])
}

pub fn render_plan_strip(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    render_plan_strip_with_theme(frame, area, state, &state.ui_prefs.theme_palette);
}

pub(super) fn render_plan_strip_with_theme(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    theme: &ThemePalette,
) {
    render_plan_strip_for_thread_with_theme(frame, area, state, state.active_thread_id(), theme);
}

pub(super) fn render_plan_strip_for_thread_with_theme(
    frame: &mut Frame<'_>,
    area: Rect,
    state: &AppState,
    thread_id: &str,
    theme: &ThemePalette,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let plan = state
        .thread_store
        .thread_plans
        .get(thread_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let tools = state
        .thread_store
        .thread_active_tools
        .get(thread_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let active_thought = active_thought_line(state, thread_id);
    let phase = resolve_live_thread_phase(state, thread_id);
    if plan.is_empty() && tools.is_empty() && active_thought.is_none() && !phase.is_busy() {
        return;
    }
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
    let turn_started_ms = state
        .thread_store
        .thread_turn_started_ms
        .get(thread_id)
        .copied();

    let mut lines = Vec::with_capacity(area.height as usize);
    let high_priority_phase = is_high_priority_phase(&phase);
    if high_priority_phase {
        if let Some(phase_line) =
            build_live_phase_strip_line(&phase, spin, state.tick_count, max_width, theme)
        {
            lines.push(phase_line);
        }
    } else if let Some(tool_line) =
        build_active_tool_line(tools, spin, !plan.is_empty(), now_ms, max_width, theme)
    {
        lines.push(tool_line);
    }

    if plan.is_empty() {
        if lines.is_empty() && tools.is_empty() {
            if let Some(thought) = active_thought {
                lines.push(build_thinking_header_line(
                    thought,
                    spin,
                    state.tick_count,
                    turn_started_ms,
                    now_ms,
                    max_width,
                    theme,
                ));
            } else if let Some(phase_line) =
                build_live_phase_strip_line(&phase, spin, state.tick_count, max_width, theme)
            {
                lines.push(phase_line);
            }
        }
    } else {
        let collapsed = state
            .thread_store
            .thread_plan_collapsed
            .get(thread_id)
            .copied()
            .unwrap_or(false);
        lines.push(build_plan_summary_line(
            plan,
            tools,
            active_thought,
            collapsed,
            spin,
            state.tick_count,
            turn_started_ms,
            now_ms,
            max_width,
            matches!(phase, LiveThreadPhase::Stalled { .. }),
            theme,
        ));
        if !collapsed {
            let (start, end) = visible_plan_window(plan);
            for (row_idx, entry) in plan[start..end].iter().enumerate() {
                if lines.len() >= area.height as usize {
                    break;
                }
                lines.push(build_plan_step_line(entry, row_idx == 0, max_width, theme));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shimmer_text_spans_handles_empty_utf8_and_tick_shifts() {
        let base = Style::default().fg(Color::DarkGray);
        let hi = Color::Cyan;

        assert!(shimmer_text_spans("", 0, base, hi).is_empty());

        // Multi-byte UTF-8 and emoji never panic across any tick
        let utf8 = "🦀🔥✨ café résumé 🚀";
        for tick in 0..30 {
            let spans = shimmer_text_spans(utf8, tick, base, hi);
            let joined: String = spans.iter().map(|s| s.content.as_ref()).collect();
            assert_eq!(joined, utf8);
        }

        // Highlight shifts across consecutive ticks
        let sample = "Subagent parallelization";
        let tick0 = shimmer_text_spans(sample, 0, base, hi);
        let tick3 = shimmer_text_spans(sample, 3, base, hi);
        let hi_text = |spans: &[Span<'_>]| -> String {
            spans
                .iter()
                .filter(|s| s.style.fg == Some(hi))
                .map(|s| s.content.as_ref())
                .collect()
        };
        assert_eq!(hi_text(&tick0), "Subag");
        assert_eq!(hi_text(&tick3), "agent");
        assert!(tick3
            .iter()
            .filter(|s| s.style.fg == Some(hi))
            .all(|s| s.style.add_modifier.contains(Modifier::BOLD)));

        // Wraps cleanly back to the start after cycle = char_len + 2
        let wrapped = shimmer_text_spans(sample, (sample.chars().count() + 2) as u64, base, hi);
        assert_eq!(hi_text(&wrapped), "Subag");
    }
}
