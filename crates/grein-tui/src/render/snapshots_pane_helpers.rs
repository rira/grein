use grein_core::{SnapshotTrigger, WorkspaceSnapshot};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::render::chrome::{
    display_width, truncate_line_spans_to_width, truncate_single_line, truncate_spans_to_width,
};
use crate::render::group_pane::push_diff_stat_spans;
use crate::render::layout::{contrast_fg_for_bg, theme_text_style};
use crate::stage_views::StageViewId;
use crate::theme::ThemePalette;

pub(super) struct SnapshotColumnLayout {
    trigger_w: usize,
    pin_w: Option<usize>,
    label_w: usize,
    diff_w: Option<usize>,
    age_w: Option<usize>,
}

impl SnapshotColumnLayout {
    pub(super) fn for_width(width: usize) -> Self {
        let (show_pin, show_diff, show_age) = (width >= 64, width >= 64, width >= 40);
        let trigger_w = if width >= 80 { 7 } else { 6 };
        let pin_w = show_pin.then_some(2);
        let diff_w = show_diff.then_some(if width >= 96 {
            16
        } else if width >= 80 {
            14
        } else {
            12
        });
        let age_w = show_age.then_some(if width >= 96 {
            7
        } else if width >= 64 {
            6
        } else {
            5
        });
        let opt_cols = 1 + usize::from(show_pin) + usize::from(show_diff) + usize::from(show_age);
        let fixed = 2
            + trigger_w
            + pin_w.unwrap_or(0)
            + diff_w.unwrap_or(0)
            + age_w.unwrap_or(0)
            + opt_cols * 2;
        Self {
            trigger_w,
            pin_w,
            label_w: width
                .saturating_sub(fixed)
                .max(if width >= 24 { 8 } else { 1 }),
            diff_w,
            age_w,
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

pub(in crate::render) fn trigger_badge_info(
    trigger: SnapshotTrigger,
    theme: &ThemePalette,
) -> (&'static str, Color) {
    match trigger {
        SnapshotTrigger::TurnStart => ("Turn", theme.accent),
        SnapshotTrigger::PreEdit => ("Edit", theme.warning),
        SnapshotTrigger::Manual => ("Manual", theme.success),
        SnapshotTrigger::PreRestore => ("Safety", theme.accent_secondary),
        SnapshotTrigger::RaceFork => ("Fork", theme.accent_secondary),
    }
}

pub(in crate::render) fn format_checkpoint_rail_spans(
    snap: &WorkspaceSnapshot,
    theme: &ThemePalette,
) -> Vec<Span<'static>> {
    let label = Style::default().fg(theme.muted);
    let short_id: String = snap.id.to_string().chars().take(8).collect();
    let (trig_label, trig_color) = trigger_badge_info(snap.trigger, theme);
    let mut spans = vec![
        Span::styled("Checkpoint: ", label),
        Span::styled(
            format!("⟲ {short_id}"),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · ", label),
        Span::styled(
            trig_label,
            Style::default().fg(trig_color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" · {}", snapshot_display_label(snap)),
            theme_text_style(theme),
        ),
    ];
    if snap.files_changed > 0 || snap.insertions > 0 || snap.deletions > 0 {
        spans.push(Span::styled(
            format!(
                " · +{} -{} ({}f)",
                snap.insertions, snap.deletions, snap.files_changed
            ),
            label,
        ));
    }
    spans
}

pub(in crate::render) fn snapshot_display_label(snap: &WorkspaceSnapshot) -> String {
    snap.label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            snap.tool_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            snap.base_branch
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(str::to_string)
        .unwrap_or_else(|| snap.id.to_string().chars().take(8).collect())
}

fn format_relative_age(created_at_ms: i64, now_ms: u64) -> String {
    if created_at_ms <= 0 {
        return "-".to_string();
    }
    let secs = now_ms.saturating_sub(created_at_ms as u64) / 1_000;
    if secs < 5 {
        "now".to_string()
    } else if secs < 60 {
        format!("{secs}s")
    } else if secs < 3_600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h", secs / 3_600)
    } else {
        format!("{}d", secs / 86_400)
    }
}

pub(super) fn format_header_title(
    snapshot_count: usize,
    slot_badge: Option<&str>,
    max_width: usize,
    theme: &ThemePalette,
) -> (Line<'static>, Option<Line<'static>>) {
    let accent_bold = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let bold_text = theme_text_style(theme).add_modifier(Modifier::BOLD);
    let desc = StageViewId::Snapshots.descriptor();
    let slot = slot_badge
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Stage");

    let left_line = Line::from(vec![
        Span::raw(" "),
        Span::styled(format!("{slot} · "), accent_bold),
        Span::styled("⟲ Time-Travel Snapshots ", bold_text),
    ]);
    let right_line = Line::from(vec![
        Span::styled(
            format!(" {snapshot_count} "),
            Style::default()
                .fg(theme.accent_secondary)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" {} ", desc.badge.trim()),
            Style::default()
                .fg(theme.pill_manage_fg)
                .bg(theme.pill_manage_bg)
                .add_modifier(Modifier::BOLD),
        ),
    ]);

    if left_line.width() + right_line.width() + 2 <= max_width {
        (left_line, Some(right_line))
    } else {
        let compact = truncate_single_line(
            &format!("⟲ Time-Travel Snapshots ({snapshot_count})"),
            max_width.saturating_sub(2),
        );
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

pub(super) fn format_summary_line(
    thread_title: &str,
    snapshots: &[WorkspaceSnapshot],
    selected: Option<&WorkspaceSnapshot>,
    width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let muted = Style::default().fg(theme.muted);
    let clean_title = if thread_title.trim().is_empty() {
        "Thread"
    } else {
        thread_title.trim()
    };
    let pinned_count = snapshots.iter().filter(|s| s.pinned).count();
    let mut spans = vec![
        Span::raw(" "),
        Span::styled(
            clean_title.to_string(),
            theme_text_style(theme).add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(branch) = selected
        .or_else(|| snapshots.first())
        .and_then(|s| s.base_branch.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        spans.push(Span::styled(" · ", muted));
        spans.push(Span::styled(
            format!("⎇ {branch}"),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
    }
    let noun = if snapshots.len() == 1 {
        "checkpoint"
    } else {
        "checkpoints"
    };
    spans.push(Span::styled(
        format!(" · {} {noun}", snapshots.len()),
        muted,
    ));
    if pinned_count > 0 {
        spans.push(Span::styled(
            format!(" · 📌 {pinned_count} pinned"),
            Style::default().fg(theme.accent_secondary),
        ));
    }
    truncate_line_spans_to_width(Line::from(spans), width)
}

pub(super) fn format_column_header_line(
    cols: &SnapshotColumnLayout,
    width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let hdr = Style::default()
        .fg(theme.muted)
        .add_modifier(Modifier::BOLD);
    let mut spans = vec![
        Span::styled("  ", hdr),
        Span::styled(pad_text("Type", cols.trigger_w), hdr),
    ];
    if let Some(pw) = cols.pin_w {
        spans.push(Span::styled("  ", hdr));
        spans.push(Span::styled(pad_text("", pw), hdr));
    }
    spans.push(Span::styled("  ", hdr));
    spans.push(Span::styled(
        pad_text("Checkpoint / Tool", cols.label_w),
        hdr,
    ));
    for (col_w, label) in [(cols.diff_w, "Diff"), (cols.age_w, "Age")] {
        if let Some(w) = col_w {
            spans.push(Span::styled("  ", hdr));
            spans.push(Span::styled(pad_text(label, w), hdr));
        }
    }
    truncate_line_spans_to_width(Line::from(spans), width)
}

pub(super) fn format_snapshot_row_line(
    snap: &WorkspaceSnapshot,
    cols: &SnapshotColumnLayout,
    selected: bool,
    now_ms: u64,
    width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let sel_style = selection_row_style(theme);
    let sel_bold = sel_style.add_modifier(Modifier::BOLD);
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
    let text_style = if selected {
        sel_bold
    } else {
        theme_text_style(theme)
    };
    let (trig_label, trig_color) = trigger_badge_info(snap.trigger, theme);
    let trig_style = if selected {
        sel_bold
    } else {
        Style::default().fg(trig_color).add_modifier(Modifier::BOLD)
    };

    let mut spans = vec![
        Span::styled(
            if selected { "▸ " } else { "  " },
            if selected { sel_bold } else { muted },
        ),
        Span::styled(pad_text(trig_label, cols.trigger_w), trig_style),
    ];
    if let Some(pw) = cols.pin_w {
        spans.push(Span::styled("  ", base_pad));
        spans.push(Span::styled(
            pad_text(if snap.pinned { "📌" } else { "" }, pw),
            base_pad,
        ));
    }
    let raw_label = snapshot_display_label(snap);
    let label_str = if cols.pin_w.is_none() && snap.pinned {
        format!("📌 {raw_label}")
    } else {
        raw_label
    };
    spans.push(Span::styled("  ", base_pad));
    spans.push(Span::styled(pad_text(&label_str, cols.label_w), text_style));

    if let Some(dw) = cols.diff_w {
        spans.push(Span::styled("  ", base_pad));
        let mut diff_spans = Vec::new();
        if snap.insertions > 0 || snap.deletions > 0 {
            if selected {
                diff_spans.push(Span::styled(
                    format!(
                        "+{} -{} ({}f)",
                        snap.insertions, snap.deletions, snap.files_changed
                    ),
                    sel_style,
                ));
            } else {
                push_diff_stat_spans(
                    &mut diff_spans,
                    "",
                    snap.insertions,
                    snap.deletions,
                    None,
                    false,
                    theme,
                );
                if snap.files_changed > 0 {
                    diff_spans.push(Span::styled(
                        format!(" ({}f)", snap.files_changed),
                        Style::default().fg(theme.muted),
                    ));
                }
            }
        } else if snap.files_changed > 0 {
            diff_spans.push(Span::styled(
                format!("+0 -0 ({}f)", snap.files_changed),
                muted,
            ));
        } else {
            diff_spans.push(Span::styled("-", muted));
        }
        push_padded_spans(&mut spans, diff_spans, dw, base_pad);
    }
    if let Some(aw) = cols.age_w {
        spans.push(Span::styled("  ", base_pad));
        spans.push(Span::styled(
            pad_text(&format_relative_age(snap.created_at_ms, now_ms), aw),
            muted,
        ));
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
