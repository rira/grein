use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Borders, Paragraph};
use ratatui::Frame;

use grein_core::{SnapshotBackend, SnapshotDiffSummary, SnapshotTrigger, WorkspaceSnapshot};

use crate::app::snapshots::{
    ArmedSnapshotAction, ArmedSnapshotActionKind, SnapshotDiffMode, SnapshotHitRow,
    SnapshotsTimelineState,
};
use crate::app::AppState;
use crate::stage_views::StageViewId;
use crate::status::now_epoch_ms;
use crate::theme::ThemePalette;

use super::chrome::{
    display_width, truncate_line_spans_to_width, truncate_single_line, truncate_spans_to_width,
    TextDisplayMetrics, UnicodeTextDisplayMetrics, SPINNER_FRAMES,
};
use super::group_pane::push_diff_stat_spans;
use super::layout::{contrast_fg_for_bg, rounded_block_styled, theme_text_style, themed_border_style};

const SNAPSHOTS_KEY_LEGEND: &str =
    "f fork · r restore · R +conv · p pin · d diff · s save · Esc close";

pub struct SnapshotsPaneRenderResult {
    pub scroll_y: usize,
    pub max_scroll: usize,
    pub inner_rect: Option<Rect>,
    pub hit_map: Vec<SnapshotHitRow>,
    pub diff_scroll_y: Option<usize>,
    pub diff_max_scroll: Option<usize>,
    pub diff_viewport_height: Option<usize>,
}

struct SnapshotColumnLayout {
    trigger_w: usize,
    pin_w: Option<usize>,
    label_w: usize,
    diff_w: Option<usize>,
    age_w: Option<usize>,
}

impl SnapshotColumnLayout {
    fn for_width(width: usize) -> Self {
        let (show_pin, show_diff, show_age) = (width >= 64, width >= 64, width >= 40);
        let trigger_w = if width >= 80 { 7 } else { 6 };
        let pin_w = show_pin.then_some(2);
        let diff_w = show_diff.then_some(if width >= 96 { 16 } else if width >= 80 { 14 } else { 12 });
        let age_w = show_age.then_some(if width >= 96 { 7 } else if width >= 64 { 6 } else { 5 });
        let opt_cols = 1 + usize::from(show_pin) + usize::from(show_diff) + usize::from(show_age);
        let fixed = 2 + trigger_w + pin_w.unwrap_or(0) + diff_w.unwrap_or(0) + age_w.unwrap_or(0) + opt_cols * 2;
        Self {
            trigger_w,
            pin_w,
            label_w: width.saturating_sub(fixed).max(if width >= 24 { 8 } else { 1 }),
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
    if pad == 0 { clipped } else { format!("{clipped}{}", " ".repeat(pad)) }
}

fn push_padded_spans(
    out: &mut Vec<Span<'static>>,
    spans: Vec<Span<'static>>,
    target_w: usize,
    pad_style: Style,
) {
    let used: usize = spans.iter().map(|s| display_width(&s.content)).sum();
    let fitted = if used <= target_w { spans } else { truncate_spans_to_width(spans, target_w) };
    let fitted_w: usize = fitted.iter().map(|s| display_width(&s.content)).sum();
    out.extend(fitted);
    let pad = target_w.saturating_sub(fitted_w);
    if pad > 0 {
        out.push(Span::styled(" ".repeat(pad), pad_style));
    }
}

pub(super) fn trigger_badge_info(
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

pub(super) fn format_checkpoint_rail_spans(
    snap: &WorkspaceSnapshot,
    theme: &ThemePalette,
) -> Vec<Span<'static>> {
    let label = Style::default().fg(theme.muted);
    let short_id: String = snap.id.to_string().chars().take(8).collect();
    let (trig_label, trig_color) = trigger_badge_info(snap.trigger, theme);
    let mut spans = vec![
        Span::styled("Checkpoint: ", label),
        Span::styled(format!("⟲ {short_id}"), Style::default().fg(theme.accent).add_modifier(Modifier::BOLD)),
        Span::styled(" · ", label),
        Span::styled(trig_label, Style::default().fg(trig_color).add_modifier(Modifier::BOLD)),
        Span::styled(format!(" · {}", snapshot_display_label(snap)), theme_text_style(theme)),
    ];
    if snap.files_changed > 0 || snap.insertions > 0 || snap.deletions > 0 {
        spans.push(Span::styled(
            format!(" · +{} -{} ({}f)", snap.insertions, snap.deletions, snap.files_changed),
            label,
        ));
    }
    spans
}

pub(super) fn snapshot_display_label(snap: &WorkspaceSnapshot) -> String {
    snap.label.as_deref().map(str::trim).filter(|s| !s.is_empty())
        .or_else(|| snap.tool_name.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .or_else(|| snap.base_branch.as_deref().map(str::trim).filter(|s| !s.is_empty()))
        .map(str::to_string)
        .unwrap_or_else(|| snap.id.to_string().chars().take(8).collect())
}

fn format_relative_age(created_at_ms: i64, now_ms: u64) -> String {
    if created_at_ms <= 0 {
        return "-".to_string();
    }
    let secs = now_ms.saturating_sub(created_at_ms as u64) / 1_000;
    if secs < 5 { "now".to_string() }
    else if secs < 60 { format!("{secs}s") }
    else if secs < 3_600 { format!("{}m", secs / 60) }
    else if secs < 86_400 { format!("{}h", secs / 3_600) }
    else { format!("{}d", secs / 86_400) }
}

fn format_header_title(
    snapshot_count: usize,
    slot_badge: Option<&str>,
    max_width: usize,
    theme: &ThemePalette,
) -> (Line<'static>, Option<Line<'static>>) {
    let accent_bold = Style::default().fg(theme.accent).add_modifier(Modifier::BOLD);
    let bold_text = theme_text_style(theme).add_modifier(Modifier::BOLD);
    let desc = StageViewId::Snapshots.descriptor();
    let slot = slot_badge.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Stage");

    let left_line = Line::from(vec![
        Span::raw(" "),
        Span::styled(format!("{slot} · "), accent_bold),
        Span::styled("⟲ Time-Travel Snapshots ", bold_text),
    ]);
    let right_line = Line::from(vec![
        Span::styled(
            format!(" {snapshot_count} "),
            Style::default().fg(theme.accent_secondary).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" {} ", desc.badge.trim()),
            Style::default().fg(theme.pill_manage_fg).bg(theme.pill_manage_bg).add_modifier(Modifier::BOLD),
        ),
    ]);

    if left_line.width() + right_line.width() + 2 <= max_width {
        (left_line, Some(right_line))
    } else {
        let compact = truncate_single_line(&format!("⟲ Time-Travel Snapshots ({snapshot_count})"), max_width.saturating_sub(2));
        (Line::from(vec![Span::raw(" "), Span::styled(compact, bold_text), Span::raw(" ")]), None)
    }
}

fn format_summary_line(
    thread_title: &str,
    snapshots: &[WorkspaceSnapshot],
    selected: Option<&WorkspaceSnapshot>,
    width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let muted = Style::default().fg(theme.muted);
    let clean_title = if thread_title.trim().is_empty() { "Thread" } else { thread_title.trim() };
    let pinned_count = snapshots.iter().filter(|s| s.pinned).count();
    let mut spans = vec![
        Span::raw(" "),
        Span::styled(clean_title.to_string(), theme_text_style(theme).add_modifier(Modifier::BOLD)),
    ];
    if let Some(branch) = selected
        .or_else(|| snapshots.first())
        .and_then(|s| s.base_branch.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        spans.push(Span::styled(" · ", muted));
        spans.push(Span::styled(format!("⎇ {branch}"), Style::default().fg(theme.accent).add_modifier(Modifier::BOLD)));
    }
    let noun = if snapshots.len() == 1 { "checkpoint" } else { "checkpoints" };
    spans.push(Span::styled(format!(" · {} {noun}", snapshots.len()), muted));
    if pinned_count > 0 {
        spans.push(Span::styled(format!(" · 📌 {pinned_count} pinned"), Style::default().fg(theme.accent_secondary)));
    }
    truncate_line_spans_to_width(Line::from(spans), width)
}

fn format_column_header_line(cols: &SnapshotColumnLayout, width: usize, theme: &ThemePalette) -> Line<'static> {
    let hdr = Style::default().fg(theme.muted).add_modifier(Modifier::BOLD);
    let mut spans = vec![Span::styled("  ", hdr), Span::styled(pad_text("Type", cols.trigger_w), hdr)];
    if let Some(pw) = cols.pin_w {
        spans.push(Span::styled("  ", hdr));
        spans.push(Span::styled(pad_text("", pw), hdr));
    }
    spans.push(Span::styled("  ", hdr));
    spans.push(Span::styled(pad_text("Checkpoint / Tool", cols.label_w), hdr));
    for (col_w, label) in [(cols.diff_w, "Diff"), (cols.age_w, "Age")] {
        if let Some(w) = col_w {
            spans.push(Span::styled("  ", hdr));
            spans.push(Span::styled(pad_text(label, w), hdr));
        }
    }
    truncate_line_spans_to_width(Line::from(spans), width)
}

fn format_snapshot_row_line(
    snap: &WorkspaceSnapshot,
    cols: &SnapshotColumnLayout,
    selected: bool,
    now_ms: u64,
    width: usize,
    theme: &ThemePalette,
) -> Line<'static> {
    let sel_style = selection_row_style(theme);
    let sel_bold = sel_style.add_modifier(Modifier::BOLD);
    let base_pad = if selected { sel_style } else { Style::default() };
    let muted = if selected { sel_style } else { Style::default().fg(theme.muted) };
    let text_style = if selected { sel_bold } else { theme_text_style(theme) };
    let (trig_label, trig_color) = trigger_badge_info(snap.trigger, theme);
    let trig_style = if selected { sel_bold } else { Style::default().fg(trig_color).add_modifier(Modifier::BOLD) };

    let mut spans = vec![
        Span::styled(if selected { "▸ " } else { "  " }, if selected { sel_bold } else { muted }),
        Span::styled(pad_text(trig_label, cols.trigger_w), trig_style),
    ];
    if let Some(pw) = cols.pin_w {
        spans.push(Span::styled("  ", base_pad));
        spans.push(Span::styled(pad_text(if snap.pinned { "📌" } else { "" }, pw), base_pad));
    }
    let raw_label = snapshot_display_label(snap);
    let label_str = if cols.pin_w.is_none() && snap.pinned { format!("📌 {raw_label}") } else { raw_label };
    spans.push(Span::styled("  ", base_pad));
    spans.push(Span::styled(pad_text(&label_str, cols.label_w), text_style));

    if let Some(dw) = cols.diff_w {
        spans.push(Span::styled("  ", base_pad));
        let mut diff_spans = Vec::new();
        if snap.insertions > 0 || snap.deletions > 0 {
            if selected {
                diff_spans.push(Span::styled(format!("+{} -{} ({}f)", snap.insertions, snap.deletions, snap.files_changed), sel_style));
            } else {
                push_diff_stat_spans(&mut diff_spans, "", snap.insertions, snap.deletions, None, false, theme);
                if snap.files_changed > 0 {
                    diff_spans.push(Span::styled(format!(" ({}f)", snap.files_changed), Style::default().fg(theme.muted)));
                }
            }
        } else if snap.files_changed > 0 {
            diff_spans.push(Span::styled(format!("+0 -0 ({}f)", snap.files_changed), muted));
        } else {
            diff_spans.push(Span::styled("-", muted));
        }
        push_padded_spans(&mut spans, diff_spans, dw, base_pad);
    }
    if let Some(aw) = cols.age_w {
        spans.push(Span::styled("  ", base_pad));
        spans.push(Span::styled(pad_text(&format_relative_age(snap.created_at_ms, now_ms), aw), muted));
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

#[allow(clippy::too_many_arguments)]
fn render_diff_box(
    f: &mut Frame,
    area: Rect,
    diff_preview: Option<&SnapshotDiffSummary>,
    diff_loading: bool,
    diff_error: Option<&str>,
    diff_mode: SnapshotDiffMode,
    has_previous: bool,
    diff_scroll_y: usize,
    tick_count: u64,
    theme: &ThemePalette,
) -> (Option<usize>, Option<usize>, Option<usize>) {
    if area.width == 0 || area.height == 0 {
        return (None, None, None);
    }
    let title_label = match diff_mode {
        SnapshotDiffMode::VsLive => " Diff vs Live Workspace ",
        SnapshotDiffMode::VsPrevious => " Diff vs Previous Snapshot ",
    };
    let mut title_spans = vec![Span::styled(
        title_label,
        Style::default().fg(theme.accent).add_modifier(Modifier::BOLD),
    )];
    if let Some(diff) = diff_preview {
        if diff.insertions > 0 || diff.deletions > 0 || diff.files_changed > 0 {
            push_diff_stat_spans(&mut title_spans, "· ", diff.insertions, diff.deletions, None, true, theme);
            title_spans.push(Span::styled(format!(" ({}f) ", diff.files_changed), Style::default().fg(theme.muted)));
        }
    }
    let inner_max_w = area.width.saturating_sub(2) as usize;
    let left_title = truncate_line_spans_to_width(Line::from(title_spans), inner_max_w);
    let hint_text = match diff_mode {
        SnapshotDiffMode::VsLive => " Tab: vs Prev ",
        SnapshotDiffMode::VsPrevious => " Tab: vs Live ",
    };
    let right_hint = Line::from(Span::styled(hint_text, Style::default().fg(theme.muted)));
    let mut block = rounded_block_styled(theme, Borders::ALL, Style::default().fg(theme.border_unfocused))
        .title(left_title.clone());
    if left_title.width() + right_hint.width() + 2 <= inner_max_w {
        block = block.title_top(right_hint.right_aligned());
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return (None, None, None);
    }

    let (width, viewport_h) = (inner.width as usize, inner.height as usize);
    if diff_loading {
        let spin = SPINNER_FRAMES[(tick_count as usize) % SPINNER_FRAMES.len()];
        let msg = truncate_single_line(&format!(" {spin} Loading snapshot diff..."), width);
        f.render_widget(Paragraph::new(Line::from(Span::styled(msg, Style::default().fg(theme.accent)))), inner);
        return (Some(0), Some(0), Some(viewport_h));
    }
    if let Some(err) = diff_error {
        let msg = truncate_single_line(&format!(" Diff error: {err}"), width);
        f.render_widget(Paragraph::new(Line::from(Span::styled(msg, Style::default().fg(theme.warning)))), inner);
        return (Some(0), Some(0), Some(viewport_h));
    }
    if diff_mode == SnapshotDiffMode::VsPrevious && !has_previous {
        let msg = truncate_single_line(" Earliest snapshot — no previous snapshot (press Tab for vs Live)", width);
        f.render_widget(Paragraph::new(Line::from(Span::styled(msg, Style::default().fg(theme.muted)))), inner);
        return (Some(0), Some(0), Some(viewport_h));
    }
    let Some(diff) = diff_preview else {
        let msg = truncate_single_line(" Diff not loaded — press d to retry", width);
        f.render_widget(Paragraph::new(Line::from(Span::styled(msg, Style::default().fg(theme.muted)))), inner);
        return (Some(0), Some(0), Some(viewport_h));
    };
    if diff.diff_text.trim().is_empty() {
        let text = if diff.files_changed > 0 || diff.insertions > 0 || diff.deletions > 0 {
            format!(" Binary or mode-only changes ({} files)", diff.files_changed)
        } else if diff_mode == SnapshotDiffMode::VsLive && has_previous {
            " Identical to live workspace — press Tab to compare vs previous snapshot".to_string()
        } else if diff_mode == SnapshotDiffMode::VsLive {
            " Identical to live workspace (no changes since this snapshot)".to_string()
        } else {
            " No file changes vs previous snapshot".to_string()
        };
        let msg = truncate_single_line(&text, width);
        f.render_widget(Paragraph::new(Line::from(Span::styled(msg, Style::default().fg(theme.muted)))), inner);
        return (Some(0), Some(0), Some(viewport_h));
    }

    let mut lines: Vec<Line<'static>> = diff.diff_text.lines().map(|raw| {
        let style = if raw.starts_with("diff ") || raw.starts_with("index ") || raw.starts_with("+++") || raw.starts_with("---") {
            Style::default().fg(theme.accent).add_modifier(Modifier::BOLD)
        } else if raw.starts_with("@@") {
            Style::default().fg(theme.diff_hunk)
        } else if raw.starts_with('+') {
            Style::default().fg(theme.diff_add)
        } else if raw.starts_with('-') {
            Style::default().fg(theme.diff_del)
        } else {
            theme_text_style(theme)
        };
        let sanitized = raw.replace('\t', "  ").replace('\r', "");
        Line::from(Span::styled(UnicodeTextDisplayMetrics.truncate_with_ellipsis(&sanitized, width), style))
    }).collect();
    if diff.truncated {
        lines.push(Line::from(Span::styled(truncate_single_line("… (diff truncated)", width), Style::default().fg(theme.muted))));
    }
    let diff_max_scroll = lines.len().saturating_sub(viewport_h);
    let scroll = diff_scroll_y.min(diff_max_scroll);
    let end = scroll.saturating_add(viewport_h).min(lines.len());
    f.render_widget(Paragraph::new(lines[scroll..end].to_vec()), inner);
    (Some(scroll), Some(diff_max_scroll), Some(viewport_h))
}

fn render_bottom_strip(
    f: &mut Frame,
    area: Rect,
    selected: Option<&WorkspaceSnapshot>,
    armed: Option<&ArmedSnapshotAction>,
    theme: &ThemePalette,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let width = area.width as usize;
    let muted = Style::default().fg(theme.muted);

    let detail_line = if let Some(snap) = selected {
        let (trig_label, trig_color) = trigger_badge_info(snap.trigger, theme);
        let short_id: String = snap.id.to_string().chars().take(8).collect();
        let backend_label = match snap.backend {
            SnapshotBackend::GitTree => "git-tree",
            SnapshotBackend::ShadowCopy => "shadow",
        };
        let mut spans = vec![
            Span::raw(" "),
            Span::styled(format!("[{trig_label}]"), Style::default().fg(trig_color).add_modifier(Modifier::BOLD)),
            Span::styled(format!(" {}", snapshot_display_label(snap)), theme_text_style(theme).add_modifier(Modifier::BOLD)),
            Span::styled(format!(" · {short_id} · {backend_label}"), muted),
        ];
        if let Some(sha) = snap.commit_oid.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let short_sha: String = sha.chars().take(7).collect();
            spans.push(Span::styled(format!(" @ {short_sha}"), muted));
        }
        if snap.pinned {
            spans.push(Span::styled(" · 📌 pinned", Style::default().fg(theme.accent_secondary)));
        }
        truncate_line_spans_to_width(Line::from(spans), width)
    } else {
        Line::from(Span::styled(truncate_single_line(" Press s or run /:checkpoint to save a snapshot", width), muted))
    };

    let action_line = if let Some(armed_action) = armed {
        let short_id: String = armed_action.snapshot_id.to_string().chars().take(8).collect();
        let msg = match armed_action.kind {
            ArmedSnapshotActionKind::RewindAndFork => format!(" Confirm Rewind & Fork from {short_id}? [y] Yes / [n] Cancel"),
            ArmedSnapshotActionKind::RestoreFilesOnly => " Confirm In-Place Restore (saves safety checkpoint)? [y] Yes / [n] Cancel".to_string(),
            ArmedSnapshotActionKind::RestoreWithConversation => " Confirm Restore Files + Conversation? [y] Yes / [n] Cancel".to_string(),
        };
        let warn_style = Style::default().fg(contrast_fg_for_bg(theme.warning, theme)).bg(theme.warning).add_modifier(Modifier::BOLD);
        Line::from(Span::styled(truncate_single_line(&msg, width), warn_style))
    } else {
        Line::from(Span::styled(truncate_single_line(&format!(" {SNAPSHOTS_KEY_LEGEND}"), width), muted))
    };

    let lines = if area.height >= 2 { vec![detail_line, action_line] } else { vec![action_line] };
    f.render_widget(Paragraph::new(lines), area);
}

#[allow(clippy::too_many_arguments)]
pub fn render_snapshots_timeline_pane(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &ThemePalette,
    timeline: &SnapshotsTimelineState,
    borders: Borders,
    pane_focused: bool,
    slot_badge: Option<&str>,
    home_dir: Option<&str>,
) -> SnapshotsPaneRenderResult {
    let snapshots = state.snapshots_for_thread(&timeline.thread_id);
    let thread_title = state.thread_store.threads.iter().find(|t| t.id == timeline.thread_id)
        .map(|t| state.display_title_for_with_home(&t.id, &t.title, home_dir))
        .unwrap_or_else(|| timeline.thread_id.clone());
    render_snapshots_timeline_with_list(
        f, area, &thread_title, snapshots, timeline, borders, pane_focused, slot_badge,
        state.tick_count, now_epoch_ms(), theme,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_snapshots_timeline_with_list(
    f: &mut Frame,
    area: Rect,
    thread_title: &str,
    snapshots: &[WorkspaceSnapshot],
    timeline: &SnapshotsTimelineState,
    borders: Borders,
    pane_focused: bool,
    slot_badge: Option<&str>,
    tick_count: u64,
    now_ms: u64,
    theme: &ThemePalette,
) -> SnapshotsPaneRenderResult {
    let empty_res = |inner_rect| SnapshotsPaneRenderResult {
        scroll_y: 0,
        max_scroll: 0,
        inner_rect,
        hit_map: Vec::new(),
        diff_scroll_y: None,
        diff_max_scroll: None,
        diff_viewport_height: None,
    };
    if area.width == 0 || area.height == 0 {
        return empty_res(None);
    }

    let (title, right_badge) = format_header_title(snapshots.len(), slot_badge, area.width.saturating_sub(2) as usize, theme);
    let mut block = rounded_block_styled(theme, borders, themed_border_style(theme, pane_focused)).title(title);
    if let Some(badge) = right_badge {
        block = block.title_top(badge.right_aligned());
    }
    let inner = block.inner(area);
    if inner.width == 0 || inner.height == 0 {
        f.render_widget(block, area);
        return empty_res(None);
    }

    let selected_idx = (!snapshots.is_empty()).then(|| {
        timeline.selected_snapshot_id
            .and_then(|id| snapshots.iter().position(|s| s.id == id))
            .unwrap_or_else(|| timeline.selected_row.min(snapshots.len() - 1))
    });
    let selected_snap = selected_idx.and_then(|idx| snapshots.get(idx));
    let has_previous = selected_idx.is_some_and(|idx| idx + 1 < snapshots.len());

    let (show_summary, show_col_header) = (inner.height >= 4, inner.height >= 6);
    let bottom_h: u16 = if inner.height >= 6 { 2 } else if inner.height >= 5 { 1 } else { 0 };
    let top_h: u16 = u16::from(show_summary) + u16::from(show_col_header);
    let show_diff_box = timeline.show_diff && inner.height >= 12;
    let diff_too_short = timeline.show_diff && inner.height < 12;
    let hint_h: u16 = u16::from(diff_too_short && inner.height >= 4);

    let (top_area, list_area, diff_area, hint_area, bottom_area) = if show_diff_box {
        let chunks = Layout::default().direction(Direction::Vertical)
            .constraints([Constraint::Length(top_h), Constraint::Fill(45), Constraint::Fill(55), Constraint::Length(bottom_h)])
            .split(inner);
        (chunks[0], chunks[1], Some(chunks[2]), None, chunks[3])
    } else if hint_h > 0 {
        let chunks = Layout::default().direction(Direction::Vertical)
            .constraints([Constraint::Length(top_h), Constraint::Min(1), Constraint::Length(hint_h), Constraint::Length(bottom_h)])
            .split(inner);
        (chunks[0], chunks[1], None, Some(chunks[2]), chunks[3])
    } else {
        let chunks = Layout::default().direction(Direction::Vertical)
            .constraints([Constraint::Length(top_h), Constraint::Min(1), Constraint::Length(bottom_h)])
            .split(inner);
        (chunks[0], chunks[1], None, None, chunks[2])
    };

    let viewport_h = list_area.height as usize;
    let max_scroll = snapshots.len().saturating_sub(viewport_h);
    let mut scroll_y = timeline.scroll_y.min(max_scroll);
    if timeline.ensure_selected_visible && viewport_h > 0 {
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
        let footer = if max_scroll > 0 { format!(" scroll {scroll_y}/{max_scroll} · Esc close ") } else { " Esc close ".to_string() };
        block = block.title_bottom(Line::from(Span::styled(footer, Style::default().fg(theme.muted))).right_aligned());
    }
    f.render_widget(block, area);

    let width = inner.width as usize;
    let cols = SnapshotColumnLayout::for_width(width);
    if top_area.height > 0 {
        let mut top_lines = Vec::with_capacity(2);
        if show_summary { top_lines.push(format_summary_line(thread_title, snapshots, selected_snap, width, theme)); }
        if show_col_header { top_lines.push(format_column_header_line(&cols, width, theme)); }
        f.render_widget(Paragraph::new(top_lines), top_area);
    }

    let mut hit_map = Vec::new();
    if snapshots.is_empty() {
        let empty_msg = truncate_single_line("  No checkpoints captured yet. Press s or run /:checkpoint to save one.", width);
        f.render_widget(Paragraph::new(Line::from(Span::styled(empty_msg, Style::default().fg(theme.muted)))), list_area);
    } else if list_area.height > 0 {
        let start = scroll_y.min(snapshots.len());
        let end = start.saturating_add(viewport_h).min(snapshots.len());
        let mut rows = Vec::with_capacity(end.saturating_sub(start));
        for (offset, snap) in snapshots[start..end].iter().enumerate() {
            let abs_idx = start + offset;
            rows.push(format_snapshot_row_line(snap, &cols, selected_idx == Some(abs_idx), now_ms, width, theme));
            hit_map.push(SnapshotHitRow { screen_y: list_area.y + offset as u16, snapshot_id: snap.id });
        }
        f.render_widget(Paragraph::new(rows), list_area);
    }

    let (diff_scroll_y, diff_max_scroll, diff_viewport_height) = if let Some(d_area) = diff_area {
        render_diff_box(
            f,
            d_area,
            timeline.diff_preview.as_ref(),
            timeline.diff_loading.is_some(),
            timeline.diff_error.as_deref(),
            timeline.diff_mode,
            has_previous,
            timeline.diff_scroll_y,
            tick_count,
            theme,
        )
    } else {
        (None, None, None)
    };
    if let Some(h_area) = hint_area {
        let hint = truncate_single_line(" Diff preview needs >=12 rows — expand pane to view", width);
        f.render_widget(Paragraph::new(Line::from(Span::styled(hint, Style::default().fg(theme.muted)))), h_area);
    }
    if bottom_area.height > 0 {
        render_bottom_strip(f, bottom_area, selected_snap, timeline.armed_action.as_ref(), theme);
    }

    SnapshotsPaneRenderResult {
        scroll_y,
        max_scroll,
        inner_rect: Some(inner),
        hit_map,
        diff_scroll_y,
        diff_max_scroll,
        diff_viewport_height,
    }
}
