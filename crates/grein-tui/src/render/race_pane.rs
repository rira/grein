use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Borders, Paragraph};
use ratatui::Frame;

use grein_core::{
    RaceApplyPreflight, RaceResolutionMode, RaceSnapshot, RaceStatus, RacerSnapshot, RacerStatus,
};

use crate::app::{AppState, ArmedRaceAction, RaceHitRow, RaceScorecardState};
use crate::stage_views::StageViewId;
use crate::status::now_epoch_ms;
use crate::theme::ThemePalette;

use super::chrome::{
    display_width, truncate_line_spans_to_width, truncate_single_line, truncate_spans_to_width,
    SPINNER_FRAMES,
};
use super::group_pane::push_diff_stat_spans;
use super::layout::{
    contrast_fg_for_bg, rounded_block_styled, theme_text_style, themed_border_style,
};
use super::trace_bars::{format_duration_ms, format_tokens_compact};

const RACE_KEY_LEGEND: &str =
    "Enter jump · a apply · o adopt · s keep · d diff · t trace · x cancel · Esc close";

pub struct RacePaneRenderResult {
    pub scroll_y: usize,
    pub max_scroll: usize,
    pub inner_rect: Option<Rect>,
    pub hit_map: Vec<RaceHitRow>,
}

struct RaceColumnLayout {
    slot_w: usize,
    provider_w: usize,
    phase_w: usize,
    time_w: Option<usize>,
    diff_w: Option<usize>,
    burn_w: Option<usize>,
    preflight_w: Option<usize>,
}

impl RaceColumnLayout {
    fn for_width(width: usize) -> Self {
        let (show_burn, show_time) = (width >= 80, width >= 80);
        let (show_preflight, show_diff) = (width >= 66, width >= 52);
        let slot_w = 3usize;
        let time_w = show_time.then_some(if width >= 96 { 6 } else { 5 });
        let diff_w = show_diff.then_some(if width >= 96 { 15 } else { 12 });
        let burn_w = show_burn.then_some(if width >= 96 { 12 } else { 8 });
        let preflight_w = show_preflight.then_some(if width >= 96 { 15 } else { 14 });
        let phase_w = match width {
            w if w >= 96 => 18,
            w if w >= 80 => 12,
            w if w >= 66 => 13,
            w if w >= 52 => 13,
            w => (w / 2).clamp(8, 13),
        };
        let opt_cols = 2
            + usize::from(show_time)
            + usize::from(show_diff)
            + usize::from(show_burn)
            + usize::from(show_preflight);
        let fixed = 2
            + slot_w
            + phase_w
            + time_w.unwrap_or(0)
            + diff_w.unwrap_or(0)
            + burn_w.unwrap_or(0)
            + preflight_w.unwrap_or(0)
            + opt_cols * 2;
        Self {
            slot_w,
            provider_w: width
                .saturating_sub(fixed)
                .max(if width >= 24 { 8 } else { 1 }),
            phase_w,
            time_w,
            diff_w,
            burn_w,
            preflight_w,
        }
    }
}

fn selection_row_style(theme: &ThemePalette) -> Style {
    let sel_bg = theme.selection_bg;
    if sel_bg == Color::Reset {
        return Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);
    }
    let sel_fg = if theme.selection_fg != Color::Reset && theme.selection_fg != sel_bg {
        theme.selection_fg
    } else {
        contrast_fg_for_bg(sel_bg, theme)
    };
    Style::default().bg(sel_bg).fg(sel_fg)
}

fn pad_text(text: &str, width: usize) -> String {
    let clipped = truncate_single_line(text, width);
    let pad = width.saturating_sub(display_width(&clipped));
    if pad == 0 {
        clipped
    } else {
        format!("{clipped}{}", " ".repeat(pad))
    }
}

fn push_padded_spans(
    out: &mut Vec<Span<'static>>,
    spans: Vec<Span<'static>>,
    target_w: usize,
    pad_style: Style,
) {
    let used: usize = spans.iter().map(|s| display_width(&s.content)).sum();
    let fitted = if used <= target_w {
        spans
    } else {
        truncate_spans_to_width(spans, target_w)
    };
    let fitted_w: usize = fitted.iter().map(|s| display_width(&s.content)).sum();
    out.extend(fitted);
    let pad = target_w.saturating_sub(fitted_w);
    if pad > 0 {
        out.push(Span::styled(" ".repeat(pad), pad_style));
    }
}

fn race_status_pill(status: RaceStatus, theme: &ThemePalette) -> (&'static str, Color) {
    match status {
        RaceStatus::Running => ("● running", theme.accent),
        RaceStatus::Ready => ("✓ ready", theme.success),
        RaceStatus::Resolved => ("✓ resolved", theme.success),
        RaceStatus::Cancelled => ("⊘ cancelled", theme.warning),
        RaceStatus::Failed => ("✗ failed", theme.error),
    }
}

fn racer_status_info(
    racer: &RacerSnapshot,
    is_winner: bool,
    spin: &str,
    theme: &ThemePalette,
) -> (&'static str, String, Color) {
    match racer.status {
        RacerStatus::Pending => ("○", "pending".to_string(), theme.muted),
        RacerStatus::Running => {
            let phase = racer
                .live_phase
                .as_ref()
                .map(|p| super::live_phase::LiveThreadPhase::from(p).compact_label());
            let label = match phase {
                Some(p) => format!("{spin} {p}"),
                None => format!("{spin} running"),
            };
            ("●", label, theme.accent)
        }
        RacerStatus::WaitingPermission => {
            let label = racer
                .live_phase
                .as_ref()
                .map(|p| super::live_phase::LiveThreadPhase::from(p).compact_label())
                .unwrap_or_else(|| "approve".to_string());
            ("⚠", label, theme.warning)
        }
        RacerStatus::Completed => (
            "✓",
            if is_winner { "★ winner" } else { "done" }.to_string(),
            theme.success,
        ),
        RacerStatus::Failed => ("✗", "failed".to_string(), theme.error),
        RacerStatus::Cancelled => ("⊘", "cancelled".to_string(), theme.warning),
        RacerStatus::Adopted => ("✓", "adopted".to_string(), theme.success),
        RacerStatus::Applied => ("✓", "applied".to_string(), theme.success),
        RacerStatus::Kept => ("✓", "kept".to_string(), theme.success),
        RacerStatus::Discarded => ("⊘", "discarded".to_string(), theme.muted),
    }
}

fn format_racer_elapsed(racer: &RacerSnapshot, now_ms: u64) -> String {
    if let Some(ms) = racer.elapsed_ms {
        return format_duration_ms(ms);
    }
    if let Some(start) = racer.started_at_ms.filter(|&s| s > 0) {
        let end = racer.ended_at_ms.unwrap_or(now_ms as i64);
        return format_duration_ms(end.saturating_sub(start).max(0) as u64);
    }
    "-".to_string()
}

fn format_racer_burn(racer: &RacerSnapshot) -> String {
    if racer.input_tokens == 0 && racer.output_tokens == 0 {
        "-".to_string()
    } else {
        format!(
            "{}/{}",
            format_tokens_compact(racer.input_tokens),
            format_tokens_compact(racer.output_tokens)
        )
    }
}

fn format_preflight_cell(
    preflight: Option<&RaceApplyPreflight>,
    theme: &ThemePalette,
) -> (String, Color) {
    match preflight {
        Some(RaceApplyPreflight::Clean) => ("✓ clean".to_string(), theme.success),
        Some(RaceApplyPreflight::Conflicts { files }) => {
            let count = files.len().max(1);
            let noun = if count == 1 { "conflict" } else { "conflicts" };
            (format!("⚠ {count} {noun}"), theme.warning)
        }
        Some(RaceApplyPreflight::DirtyTarget { .. }) => {
            ("⚠ dirty target".to_string(), theme.warning)
        }
        Some(RaceApplyPreflight::Unsupported { .. }) => ("⊘ unsupported".to_string(), theme.muted),
        None => ("-".to_string(), theme.muted),
    }
}

fn format_racer_provider_label(racer: &RacerSnapshot) -> String {
    let base = racer
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            racer
                .label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("agent");
    let mut parts = vec![base.to_string()];
    if let Some(m) = racer
        .model_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
    {
        parts.push(m.to_string());
    }
    if let Some(e) = racer
        .effort_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(e.to_string());
    }
    parts.join(" · ")
}

fn format_header_title(
    race: Option<&RaceSnapshot>,
    slot_badge: Option<&str>,
    max_width: usize,
    theme: &ThemePalette,
) -> (Line<'static>, Option<Line<'static>>) {
    let accent_bold = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let bold_text = theme_text_style(theme).add_modifier(Modifier::BOLD);
    let desc = StageViewId::RaceScorecard.descriptor();
    let slot = slot_badge
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Stage");
    let left_line = Line::from(vec![
        Span::raw(" "),
        Span::styled(format!("{slot} · "), accent_bold),
        Span::styled("◈ Race Scorecard ", bold_text),
    ]);
    let mut right_spans = Vec::new();
    if let Some(r) = race {
        let (pill_label, pill_color) = race_status_pill(r.status, theme);
        right_spans.push(Span::styled(
            format!(" {pill_label} "),
            Style::default().fg(pill_color).add_modifier(Modifier::BOLD),
        ));
    }
    right_spans.push(Span::styled(
        format!(" {} ", desc.badge.trim()),
        Style::default()
            .fg(theme.pill_manage_fg)
            .bg(theme.pill_manage_bg)
            .add_modifier(Modifier::BOLD),
    ));
    let right_line = Line::from(right_spans);
    if left_line.width() + right_line.width() + 2 <= max_width {
        (left_line, Some(right_line))
    } else {
        let compact = truncate_single_line("◈ Race Scorecard", max_width.saturating_sub(2));
        (
            Line::from(vec![
                Span::raw(" "),
                Span::styled(compact, bold_text),
                Span::raw(" "),
            ]),
            None,
        )
    }
}

fn format_summary_lines(
    race: &RaceSnapshot,
    width: usize,
    two_lines: bool,
    theme: &ThemePalette,
) -> Vec<Line<'static>> {
    let muted = Style::default().fg(theme.muted);
    let branch = race
        .base_branch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("HEAD");
    let short_sha: String = race
        .base_ref
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(7).collect())
        .unwrap_or_default();

    let mut line1 = vec![
        Span::raw(" "),
        Span::styled(
            format!("⎇ {branch}"),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if !short_sha.is_empty() {
        line1.push(Span::styled(format!(" @ {short_sha}"), muted));
    }
    if race.base_dirty {
        line1.push(Span::styled(
            "  ⚠ dirty base",
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if let Some(mode) = race.resolution_mode {
        line1.push(Span::styled(
            format!("  · resolved: {}", mode.as_str()),
            Style::default()
                .fg(theme.success)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if !two_lines && !race.prompt.trim().is_empty() {
        let used: usize = line1.iter().map(|s| display_width(&s.content)).sum();
        let rem = width.saturating_sub(used + 5);
        if rem >= 8 {
            let clip = truncate_single_line(&race.prompt, rem);
            line1.push(Span::styled("  │  ", muted));
            line1.push(Span::styled(format!("\"{clip}\""), theme_text_style(theme)));
        }
    }

    let mut out = vec![truncate_line_spans_to_width(Line::from(line1), width)];
    if two_lines {
        let clip = truncate_single_line(&race.prompt, width.saturating_sub(3));
        out.push(truncate_line_spans_to_width(
            Line::from(vec![
                Span::styled(" Prompt: ", muted),
                Span::styled(format!("\"{clip}\""), theme_text_style(theme)),
            ]),
            width,
        ));
    }
    out
}

fn format_column_header_line(
    cols: &RaceColumnLayout,
    width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let hdr = Style::default()
        .fg(theme.muted)
        .add_modifier(Modifier::BOLD);
    let mut spans = vec![
        Span::styled("  ", hdr),
        Span::styled(pad_text("#", cols.slot_w), hdr),
        Span::styled("  ", hdr),
        Span::styled(pad_text("Provider / Model", cols.provider_w), hdr),
        Span::styled("  ", hdr),
        Span::styled(pad_text("Status", cols.phase_w), hdr),
    ];
    for (col_w, label) in [
        (cols.time_w, "Time"),
        (cols.diff_w, "Diff"),
        (cols.burn_w, "Burn"),
        (cols.preflight_w, "Preflight"),
    ] {
        if let Some(w) = col_w {
            spans.push(Span::styled("  ", hdr));
            spans.push(Span::styled(pad_text(label, w), hdr));
        }
    }
    truncate_line_spans_to_width(Line::from(spans), width)
}

#[allow(clippy::too_many_arguments)]
fn format_racer_row_line(
    racer: &RacerSnapshot,
    idx: usize,
    is_winner: bool,
    cols: &RaceColumnLayout,
    selected: bool,
    spin: &str,
    now_ms: u64,
    width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let sel_style = selection_row_style(theme);
    let sel_bold = sel_style.add_modifier(Modifier::BOLD);
    let muted = if selected {
        sel_style
    } else {
        Style::default().fg(theme.muted)
    };
    let text_style = if selected {
        sel_bold
    } else if is_winner {
        theme_text_style(theme).add_modifier(Modifier::BOLD)
    } else {
        theme_text_style(theme)
    };
    let base_pad = if selected {
        sel_style
    } else {
        Style::default()
    };
    let slot_style = if selected {
        sel_bold
    } else if is_winner {
        Style::default()
            .fg(theme.success)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    };

    let (glyph, phase_text, phase_color) = racer_status_info(racer, is_winner, spin, theme);
    let status_text = format!("{glyph} {phase_text}");
    let status_style = if selected {
        sel_bold
    } else {
        Style::default().fg(phase_color)
    };
    let mut spans = vec![
        Span::styled(
            if selected { "▸ " } else { "  " },
            if selected { sel_bold } else { muted },
        ),
        Span::styled(pad_text(&format!("#{}", idx + 1), cols.slot_w), slot_style),
        Span::styled("  ", base_pad),
        Span::styled(
            pad_text(&format_racer_provider_label(racer), cols.provider_w),
            text_style,
        ),
        Span::styled("  ", base_pad),
        Span::styled(pad_text(&status_text, cols.phase_w), status_style),
    ];

    if let Some(time_w) = cols.time_w {
        spans.push(Span::styled("  ", base_pad));
        spans.push(Span::styled(
            pad_text(&format_racer_elapsed(racer, now_ms), time_w),
            muted,
        ));
    }
    if let Some(diff_w) = cols.diff_w {
        spans.push(Span::styled("  ", base_pad));
        let mut diff_spans = Vec::new();
        if racer.insertions > 0 || racer.deletions > 0 || racer.files_changed > 0 {
            if selected {
                diff_spans.push(Span::styled(
                    format!(
                        "+{} -{} ({}f)",
                        racer.insertions, racer.deletions, racer.files_changed
                    ),
                    sel_style,
                ));
            } else {
                push_diff_stat_spans(
                    &mut diff_spans,
                    "",
                    racer.insertions,
                    racer.deletions,
                    None,
                    false,
                    theme,
                );
                if racer.files_changed > 0 {
                    diff_spans.push(Span::styled(
                        format!(" ({}f)", racer.files_changed),
                        Style::default().fg(theme.muted),
                    ));
                }
            }
        } else {
            diff_spans.push(Span::styled("-", muted));
        }
        push_padded_spans(&mut spans, diff_spans, diff_w, base_pad);
    }
    if let Some(burn_w) = cols.burn_w {
        spans.push(Span::styled("  ", base_pad));
        spans.push(Span::styled(
            pad_text(&format_racer_burn(racer), burn_w),
            muted,
        ));
    }
    if let Some(preflight_w) = cols.preflight_w {
        spans.push(Span::styled("  ", base_pad));
        let (pf_text, pf_color) = format_preflight_cell(racer.preflight.as_ref(), theme);
        let pf_style = if selected {
            sel_style
        } else {
            Style::default().fg(pf_color)
        };
        spans.push(Span::styled(pad_text(&pf_text, preflight_w), pf_style));
    }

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

fn resolution_mode_label(mode: RaceResolutionMode) -> &'static str {
    match mode {
        RaceResolutionMode::Apply => "Apply (3-way)",
        RaceResolutionMode::Adopt => "Adopt branch",
        RaceResolutionMode::Keep => "Keep worktree",
        RaceResolutionMode::Discard => "Discard",
    }
}

fn render_bottom_strip(
    f: &mut Frame,
    area: Rect,
    race: &RaceSnapshot,
    selected: Option<(usize, &RacerSnapshot)>,
    armed: Option<&ArmedRaceAction>,
    theme: &ThemePalette,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let width = area.width as usize;
    let muted = Style::default().fg(theme.muted);

    let detail_line = if let Some((idx, racer)) = selected {
        let mut spans = vec![
            Span::raw(" "),
            Span::styled(
                format!("#{} {}", idx + 1, format_racer_provider_label(racer)),
                theme_text_style(theme).add_modifier(Modifier::BOLD),
            ),
        ];
        if let Some(ref pf) = racer.preflight {
            let (pf_text, pf_color) = format_preflight_cell(Some(pf), theme);
            spans.push(Span::styled(" · ", muted));
            spans.push(Span::styled(
                pf_text,
                Style::default().fg(pf_color).add_modifier(Modifier::BOLD),
            ));
            match pf {
                RaceApplyPreflight::Conflicts { files } if !files.is_empty() => {
                    let preview = files.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
                    let suffix = if files.len() > 3 { ", …" } else { "" };
                    spans.push(Span::styled(format!(" ({preview}{suffix})"), muted));
                }
                RaceApplyPreflight::DirtyTarget { dirty_files } => {
                    spans.push(Span::styled(format!(" ({dirty_files} dirty)"), muted));
                }
                RaceApplyPreflight::Unsupported { reason } => {
                    spans.push(Span::styled(format!(" ({reason})"), muted));
                }
                _ => {}
            }
        } else if let Some(err) = racer
            .error
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            spans.push(Span::styled(" · ", muted));
            spans.push(Span::styled(
                truncate_single_line(err, width.saturating_sub(24)),
                Style::default().fg(theme.error),
            ));
        } else if let Some(branch) = racer.branch_name.as_deref().filter(|s| !s.is_empty()) {
            spans.push(Span::styled(format!(" · ⎇ {branch}"), muted));
        }
        truncate_line_spans_to_width(Line::from(spans), width)
    } else {
        Line::from(Span::styled(
            truncate_single_line(" Select a racer to inspect or resolve", width),
            muted,
        ))
    };

    let action_line = if let Some(armed_state) = armed.filter(|a| a.race_id == race.id) {
        let slot_num = race
            .racers
            .iter()
            .position(|r| r.thread_id.to_string() == armed_state.winner_thread_id)
            .map_or(1, |i| i + 1);
        let mode_label = resolution_mode_label(armed_state.mode);
        let msg = if armed_state.requires_dirty_override {
            format!(" Dirty target! Confirm {mode_label} on #{slot_num} (allow dirty)? [y] Yes / [n] Cancel")
        } else {
            format!(" Confirm {mode_label} on #{slot_num}? [y] Yes / [n] Cancel")
        };
        let warn_style = Style::default()
            .fg(contrast_fg_for_bg(theme.warning, theme))
            .bg(theme.warning)
            .add_modifier(Modifier::BOLD);
        Line::from(Span::styled(truncate_single_line(&msg, width), warn_style))
    } else if race.status == RaceStatus::Resolved {
        let winner_slot = race
            .winner_thread_id
            .and_then(|wid| race.racers.iter().position(|r| r.thread_id == wid))
            .map(|i| format!("#{}", i + 1))
            .unwrap_or_else(|| "winner".to_string());
        let mode_str = race
            .resolution_mode
            .map(resolution_mode_label)
            .unwrap_or("Resolved");
        let text =
            format!(" {mode_str} on {winner_slot} · Enter jump · d diff · t trace · Esc close");
        Line::from(Span::styled(
            truncate_single_line(&text, width),
            Style::default()
                .fg(theme.success)
                .add_modifier(Modifier::BOLD),
        ))
    } else {
        Line::from(Span::styled(
            truncate_single_line(&format!(" {RACE_KEY_LEGEND}"), width),
            muted,
        ))
    };

    let lines = if area.height >= 2 {
        vec![detail_line, action_line]
    } else {
        vec![action_line]
    };
    f.render_widget(Paragraph::new(lines), area);
}

#[allow(clippy::too_many_arguments)]
pub fn render_race_scorecard_pane(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &ThemePalette,
    scorecard: &RaceScorecardState,
    borders: Borders,
    pane_focused: bool,
    slot_badge: Option<&str>,
) -> RacePaneRenderResult {
    render_race_scorecard_with_snapshot(
        f,
        area,
        state.active_race_for_scorecard(),
        scorecard,
        borders,
        pane_focused,
        slot_badge,
        state.tick_count,
        now_epoch_ms(),
        theme,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_race_scorecard_with_snapshot(
    f: &mut Frame,
    area: Rect,
    race: Option<&RaceSnapshot>,
    scorecard: &RaceScorecardState,
    borders: Borders,
    pane_focused: bool,
    slot_badge: Option<&str>,
    tick_count: u64,
    now_ms: u64,
    theme: &ThemePalette,
) -> RacePaneRenderResult {
    let empty_res = |inner_rect| RacePaneRenderResult {
        scroll_y: 0,
        max_scroll: 0,
        inner_rect,
        hit_map: Vec::new(),
    };
    if area.width == 0 || area.height == 0 {
        return empty_res(None);
    }

    let (title, right_badge) = format_header_title(
        race,
        slot_badge,
        area.width.saturating_sub(2) as usize,
        theme,
    );
    let mut block =
        rounded_block_styled(theme, borders, themed_border_style(theme, pane_focused)).title(title);
    if let Some(badge) = right_badge {
        block = block.title_top(badge.right_aligned());
    }

    let inner = block.inner(area);
    if inner.width == 0 || inner.height == 0 {
        f.render_widget(block, area);
        return empty_res(None);
    }

    let Some(race) = race else {
        if area.width >= 24 && area.height >= 4 {
            block = block.title_bottom(
                Line::from(Span::styled(
                    " Esc close ",
                    Style::default().fg(theme.muted),
                ))
                .right_aligned(),
            );
        }
        f.render_widget(block, area);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  No active race found for this scorecard.",
                Style::default().fg(theme.muted),
            ))),
            inner,
        );
        return empty_res(Some(inner));
    };

    let selected_idx =
        (!race.racers.is_empty()).then(|| scorecard.selected_slot.min(race.racers.len() - 1));
    let selected_pair = selected_idx.and_then(|idx| race.racers.get(idx).map(|r| (idx, r)));
    let (show_summary, two_summary_lines, show_col_header) =
        (inner.height >= 4, inner.height >= 7, inner.height >= 6);
    let bottom_h: u16 = if inner.height >= 6 {
        2
    } else if inner.height >= 5 {
        1
    } else {
        0
    };
    let summary_h: u16 = if !show_summary {
        0
    } else if two_summary_lines {
        2
    } else {
        1
    };
    let top_h = summary_h + u16::from(show_col_header);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(top_h),
            Constraint::Min(1),
            Constraint::Length(bottom_h),
        ])
        .split(inner);
    let (top_area, table_area, bottom_area) = (chunks[0], chunks[1], chunks[2]);

    let viewport_h = table_area.height as usize;
    let max_scroll = race.racers.len().saturating_sub(viewport_h);
    let mut scroll_y = scorecard.scroll_y.min(max_scroll);
    if scorecard.ensure_selected_visible && viewport_h > 0 {
        if let Some(sel) = selected_idx {
            if sel >= scroll_y.saturating_add(viewport_h) {
                scroll_y = sel.saturating_add(1).saturating_sub(viewport_h);
            }
            if sel < scroll_y {
                scroll_y = sel;
            }
            scroll_y = scroll_y.min(max_scroll);
        }
    }

    if area.width >= 30 && area.height >= 4 {
        let footer = if max_scroll > 0 {
            format!(" scroll {scroll_y}/{max_scroll} · Esc close ")
        } else {
            " Esc close ".to_string()
        };
        block = block.title_bottom(
            Line::from(Span::styled(footer, Style::default().fg(theme.muted))).right_aligned(),
        );
    }
    f.render_widget(block, area);

    let width = inner.width as usize;
    let cols = RaceColumnLayout::for_width(width);
    if top_area.height > 0 {
        let mut top_lines = Vec::with_capacity(top_h as usize);
        if show_summary {
            top_lines.extend(format_summary_lines(race, width, two_summary_lines, theme));
        }
        if show_col_header {
            top_lines.push(format_column_header_line(&cols, width, theme));
        }
        f.render_widget(Paragraph::new(top_lines), top_area);
    }

    let mut hit_map = Vec::new();
    let spin = SPINNER_FRAMES[(tick_count as usize) % SPINNER_FRAMES.len()];
    if race.racers.is_empty() {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  No racers registered for this race.",
                Style::default().fg(theme.muted),
            ))),
            table_area,
        );
    } else {
        let start = scroll_y.min(race.racers.len());
        let end = start.saturating_add(viewport_h).min(race.racers.len());
        let mut rows = Vec::with_capacity(end.saturating_sub(start));
        for (offset, racer) in race.racers[start..end].iter().enumerate() {
            let abs_idx = start + offset;
            let is_winner = race.winner_thread_id == Some(racer.thread_id);
            rows.push(format_racer_row_line(
                racer,
                abs_idx,
                is_winner,
                &cols,
                selected_idx == Some(abs_idx),
                spin,
                now_ms,
                width,
                theme,
            ));
            hit_map.push(RaceHitRow {
                screen_y: table_area.y + offset as u16,
                slot: abs_idx,
                thread_id: racer.thread_id.to_string(),
            });
        }
        f.render_widget(Paragraph::new(rows), table_area);
    }

    if bottom_area.height > 0 {
        render_bottom_strip(
            f,
            bottom_area,
            race,
            selected_pair,
            scorecard.armed_action.as_ref(),
            theme,
        );
    }
    RacePaneRenderResult {
        scroll_y,
        max_scroll,
        inner_rect: Some(inner),
        hit_map,
    }
}
