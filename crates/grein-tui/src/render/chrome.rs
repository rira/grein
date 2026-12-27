use crate::app::render_cache::StatusNoticeKind;
use crate::app::AppState;
use crate::engine_port::{SubagentSnapshot, SubagentStatus};
use crate::search::{SearchDirection, TranscriptSearchState};
use crate::status::now_epoch_ms;
use crate::theme::ThemePalette;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use super::chrome_stage::{
    active_selection_hint, build_split_telemetry_segment, compact_manage_chord_label,
    resolve_status_left_hint, resolve_status_mode_pill, right_segments_width,
    RightTelemetrySegment,
};
use super::layout::{contrast_fg_for_bg, rounded_block, theme_text_style};

pub(super) const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub(crate) fn format_elapsed_ms(started_at_ms: u64, now_ms: u64) -> String {
    if started_at_ms == 0 {
        return "0s".to_string();
    }
    let secs = now_ms.saturating_sub(started_at_ms) / 1000;
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

pub(crate) fn format_subagent_elapsed(
    started_at_ms: u64,
    completed_at_ms: Option<u64>,
    status: SubagentStatus,
    now_ms: u64,
) -> Option<String> {
    match status {
        SubagentStatus::Running => Some(format_elapsed_ms(started_at_ms, now_ms)),
        SubagentStatus::Completed | SubagentStatus::Failed => {
            completed_at_ms.map(|end_ms| format_elapsed_ms(started_at_ms, end_ms))
        }
    }
}

pub trait TextDisplayMetrics: Send + Sync {
    fn display_width(&self, text: &str) -> usize;
    fn truncate_to_width<'a>(&self, text: &'a str, max_width: usize) -> (&'a str, usize);
    fn truncate_with_ellipsis(&self, text: &str, max_width: usize) -> String;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct UnicodeTextDisplayMetrics;

impl TextDisplayMetrics for UnicodeTextDisplayMetrics {
    fn display_width(&self, text: &str) -> usize {
        unicode_width::UnicodeWidthStr::width(text)
    }

    fn truncate_to_width<'a>(&self, text: &'a str, max_width: usize) -> (&'a str, usize) {
        unicode_truncate::UnicodeTruncateStr::unicode_truncate(text, max_width)
    }

    fn truncate_with_ellipsis(&self, text: &str, max_width: usize) -> String {
        if max_width == 0 {
            return String::new();
        }
        if self.display_width(text) <= max_width {
            return text.to_string();
        }
        if max_width == 1 {
            return self.truncate_to_width(text, 1).0.to_string();
        }
        let (prefix, _) = self.truncate_to_width(text, max_width.saturating_sub(1));
        let mut out = String::with_capacity(prefix.len() + '…'.len_utf8());
        out.push_str(prefix);
        out.push('…');
        out
    }
}

pub(super) fn display_width(text: &str) -> usize {
    UnicodeTextDisplayMetrics.display_width(text)
}

pub(super) fn truncate_single_line(text: &str, max_width: usize) -> String {
    let sanitized: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    UnicodeTextDisplayMetrics.truncate_with_ellipsis(&sanitized, max_width)
}

pub(super) fn truncate_spans_to_width(
    spans: Vec<Span<'static>>,
    max_width: usize,
) -> Vec<Span<'static>> {
    if max_width == 0 {
        return Vec::new();
    }
    let total_w: usize = spans.iter().map(|s| display_width(&s.content)).sum();
    if total_w <= max_width {
        return spans;
    }
    let mut out = Vec::with_capacity(spans.len());
    let mut used = 0usize;
    for span in spans {
        let remaining = max_width.saturating_sub(used);
        if remaining == 0 {
            break;
        }
        let span_w = display_width(&span.content);
        if span_w <= remaining {
            used += span_w;
            out.push(span);
        } else {
            let clipped =
                UnicodeTextDisplayMetrics.truncate_with_ellipsis(&span.content, remaining);
            if !clipped.is_empty() {
                out.push(Span::styled(clipped, span.style));
            }
            break;
        }
    }
    out
}

pub(super) fn truncate_line_spans_to_width(line: Line<'static>, max_width: usize) -> Line<'static> {
    Line::from(truncate_spans_to_width(line.spans, max_width))
}

pub(super) fn tail_single_line(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let trimmed_end = text.trim_end();
    if trimmed_end.is_empty() {
        return String::new();
    }
    let window_bytes = max_chars.saturating_mul(8).max(256);
    let mut start = trimmed_end.len().saturating_sub(window_bytes);
    while start < trimmed_end.len() && !trimmed_end.is_char_boundary(start) {
        start += 1;
    }
    let window = &trimmed_end[start..];
    let normalized: String = window.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return if start > 0 && !trimmed_end[..start].trim_end().is_empty() {
            "…".to_string()
        } else {
            String::new()
        };
    }
    let char_count = normalized.chars().count();
    let truncated =
        char_count > max_chars || (start > 0 && !trimmed_end[..start].trim_end().is_empty());
    if !truncated {
        return normalized;
    }
    if max_chars == 1 {
        return normalized
            .chars()
            .last()
            .map(|ch| ch.to_string())
            .unwrap_or_default();
    }
    let keep = max_chars - 1;
    let tail_start_byte = normalized
        .char_indices()
        .rev()
        .nth(keep - 1)
        .map(|(idx, _)| idx)
        .unwrap_or(0);
    let mut out = String::with_capacity('…'.len_utf8() + normalized.len() - tail_start_byte);
    out.push('…');
    out.push_str(&normalized[tail_start_byte..]);
    out
}

pub(super) fn render_subagent_strip(
    f: &mut Frame,
    area: Rect,
    subagents: &[SubagentSnapshot],
    theme: &ThemePalette,
) {
    let running: Vec<&SubagentSnapshot> = subagents
        .iter()
        .filter(|s| s.status == SubagentStatus::Running)
        .collect();
    if running.is_empty() {
        return;
    }
    let now_ms = now_epoch_ms();
    let inner_rows = area.height.saturating_sub(2) as usize;
    let show_overflow = running.len() > inner_rows || running.len() > 5;
    let visible_cap = if show_overflow {
        inner_rows.saturating_sub(1).min(5)
    } else {
        running.len().min(5)
    };
    let mut lines: Vec<Line<'static>> = Vec::new();
    for sa in running.iter().copied().take(visible_cap) {
        let (glyph, color, default_act) = match sa.status {
            SubagentStatus::Running => ("●", theme.accent, "working"),
            SubagentStatus::Completed => ("✓", theme.success, "done"),
            SubagentStatus::Failed => ("✗", theme.error, "failed"),
        };
        let activity = sa
            .activity
            .as_deref()
            .filter(|a| !a.trim().is_empty())
            .unwrap_or(default_act);
        let elapsed = format_elapsed_ms(sa.started_at_ms, now_ms);

        let mut spans = vec![
            Span::styled(
                format!("{glyph} "),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("Agent({}: {})", sa.agent_type, sa.role),
                theme_text_style(theme).add_modifier(Modifier::BOLD),
            ),
        ];
        if let Some(ref model) = sa.model {
            if !model.trim().is_empty() {
                spans.push(Span::styled(
                    format!(" · {model}"),
                    Style::default().fg(theme.muted),
                ));
            }
        }
        spans.push(Span::styled(
            format!("  {activity} · {elapsed}"),
            theme_text_style(theme),
        ));
        lines.push(Line::from(spans));
    }

    if show_overflow && running.len() > visible_cap {
        let overflow = running.len() - visible_cap;
        lines.push(Line::from(Span::styled(
            format!("+{overflow} more"),
            Style::default().fg(theme.muted),
        )));
    }

    let block = rounded_block(theme, false).title(" Subagents ");
    let widget = Paragraph::new(lines).block(block);
    f.render_widget(widget, area);
}

pub(super) fn format_status_git_branch(branch: &str) -> String {
    let clean = branch.trim();
    if let Some(rest) = clean.strip_prefix("worktree-") {
        if rest.len() >= 8
            && rest.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
            && rest.bytes().filter(|b| b.is_ascii_hexdigit()).count() >= 8
        {
            let short_id: String = rest.chars().take(8).collect();
            return format!("worktree: {short_id}");
        }
    }
    if let Some(stripped) = clean.strip_suffix("-wt") {
        if !stripped.is_empty() {
            return format!("worktree: {stripped}");
        }
    }
    clean.to_string()
}

pub(super) fn render_status_bar_with_theme(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    subagent_count: usize,
    search: &TranscriptSearchState,
    theme: &ThemePalette,
) -> Option<Position> {
    if area.height == 0 || area.width == 0 {
        return None;
    }

    let bar_bg = theme.status_bar_bg;
    let active_id = state.active_thread_id();
    let active_is_terminal = state.is_terminal_thread(active_id);
    let active_is_group = state
        .thread_store
        .thread_meta
        .get(active_id)
        .is_some_and(|m| m.kind == grein_core::ThreadKind::Group);
    let tree_focused = state.interaction.focused_pane == crate::app::PaneFocus::Tree;

    let status = state
        .thread_store
        .thread_statuses
        .get(active_id)
        .map(String::as_str)
        .unwrap_or("idle");
    let active_tool = state
        .thread_store
        .thread_active_tool
        .get(active_id)
        .and_then(|t| t.as_deref())
        .filter(|t| !t.trim().is_empty());
    let thought = state
        .thread_store
        .thread_thoughts
        .get(active_id)
        .map(String::as_str)
        .filter(|t| !t.trim().is_empty());

    let is_busy = !active_is_terminal
        && !active_is_group
        && (matches!(
            status,
            "streaming" | "executing" | "thinking" | "connecting" | "waiting" | "cancelling"
        ) || state
            .thread_store
            .cancelling_threads
            .contains_key(active_id)
            || active_tool.is_some()
            || thought.is_some());

    let inspecting_subagent = !tree_focused
        && state.is_subagent_inspector_visible()
        && (!state.split.is_split() || state.split.is_stage_focused());
    let inspecting_trace = !tree_focused
        && !inspecting_subagent
        && state.is_trace_inspector_visible()
        && (!state.split.is_split() || state.split.is_stage_focused());
    let active_stage_view = (!tree_focused
        && !inspecting_subagent
        && !inspecting_trace
        && !state.is_worktree_diff_preview()
        && (!state.split.is_split() || state.split.is_stage_focused()))
    .then(|| state.active_stage_view())
    .flatten();
    let (pill_text, pill_bg, pill_fg) = resolve_status_mode_pill(
        state,
        theme,
        tree_focused,
        inspecting_subagent,
        inspecting_trace,
        active_stage_view,
        active_is_group,
        active_is_terminal,
    );

    let sa_label = match subagent_count {
        0 => "0 subagents".to_string(),
        1 => "1 active subagent".to_string(),
        n => format!("{n} active subagents"),
    };

    let vis = &state.ui_prefs.chrome_visibility;
    let muted_style = Style::default().fg(theme.muted).bg(bar_bg);
    let mut right_segments: Vec<RightTelemetrySegment> = Vec::new();
    let mouse_off_label = (!state.ui_prefs.mouse_capture)
        .then(|| format!("mouse:off ({} m)", compact_manage_chord_label(state)));
    if let Some(ref label) = mouse_off_label {
        right_segments.push(RightTelemetrySegment {
            text: label.clone(),
            compact: Some("mouse:off".to_string()),
            style: Style::default().fg(theme.warning).bg(bar_bg),
            priority: 0,
        });
    }
    if state.split.is_split() {
        right_segments.push(build_split_telemetry_segment(
            state,
            tree_focused,
            theme,
            bar_bg,
        ));
    }

    let show_footer_subagents = vis.show_footer_subagents
        && !(vis.hide_zero_subagents && subagent_count == 0)
        && (!active_is_group || (state.split.is_split() && subagent_count > 0));
    if active_is_group {
        right_segments.push(RightTelemetrySegment {
            text: "group".to_string(),
            compact: None,
            style: muted_style,
            priority: 1,
        });
    }
    if show_footer_subagents {
        let sa_style = if subagent_count > 0 {
            Style::default().fg(theme.accent).bg(bar_bg)
        } else {
            muted_style
        };
        right_segments.push(RightTelemetrySegment {
            text: sa_label.clone(),
            compact: None,
            style: sa_style,
            priority: if subagent_count > 0 { 1 } else { 2 },
        });
    }

    let total_right_chars = right_segments_width(&right_segments);

    let mut spans = vec![
        Span::styled(
            pill_text,
            Style::default()
                .fg(pill_fg)
                .bg(pill_bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ", Style::default().bg(bar_bg)),
    ];
    let mut left_len = display_width(pill_text) + 1;
    if state.ui_prefs.sandbox_mode || state.services.sandbox_mode {
        spans.push(Span::styled(
            " SANDBOX ",
            Style::default()
                .fg(theme.warning)
                .bg(theme.selection_bg)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(" ", Style::default().bg(bar_bg)));
        left_len += display_width(" SANDBOX ") + 1;
    }
    if let Some(host) = state.remote_host() {
        let short_host = truncate_single_line(host, 24);
        if !short_host.is_empty() {
            let pill = format!(" REMOTE {short_host} ");
            left_len += display_width(&pill) + 1;
            spans.push(Span::styled(
                pill,
                Style::default()
                    .fg(contrast_fg_for_bg(theme.accent, theme))
                    .bg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(" ", Style::default().bg(bar_bg)));
        }
    }
    if let Some((pill, color)) = super::profile_modal::status_bar_profile_badge(state, theme) {
        left_len += display_width(&pill) + 1;
        spans.push(Span::styled(
            pill,
            Style::default()
                .fg(color)
                .bg(theme.selection_bg)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(" ", Style::default().bg(bar_bg)));
    }

    let width = area.width as usize;
    if let Some(ref reason) = state.daemon_disconnected {
        let badge = if crate::app::render_cache::is_reconnect_timed_out(reason) {
            " disconnected "
        } else if width >= 80 {
            " disconnected · reconnecting "
        } else {
            " reconnecting "
        };
        spans.push(Span::styled(
            badge,
            Style::default()
                .fg(theme.error)
                .bg(theme.selection_bg)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(" ", Style::default().bg(bar_bg)));
        left_len += display_width(badge) + 1;
    }
    let mut min_right_reserve = if show_footer_subagents && subagent_count > 0 {
        (display_width(&sa_label) + 4).min(total_right_chars + 3)
    } else {
        0
    };
    if let Some(ref label) = mouse_off_label {
        let desired = if width >= 34 {
            display_width(label) + 2
        } else {
            display_width("mouse:off") + 2
        };
        min_right_reserve = min_right_reserve.max(desired);
    }

    let mut search_cursor_pos = None;
    if search.is_visible() {
        let prefix = match search.direction {
            SearchDirection::Forward => '/',
            SearchDirection::Reverse => '?',
        };
        let query_part = format!("{prefix}{}", search.query);
        let counter_part = format!(" {}", search.counter_label());
        let search_hint = if search.editing {
            " · Enter/Esc"
        } else {
            " · [n]ext [N]prev [Esc] clear"
        };
        let counter_color = if search.matches.is_empty() && !search.query.is_empty() {
            theme.error
        } else {
            theme.accent
        };
        let cursor_idx = crate::search::clamp_char_boundary(&search.query, search.cursor);
        let before_cursor = &search.query[..cursor_idx];
        let query_cursor_col = left_len + 1 + display_width(before_cursor);
        if search.editing && !state.has_active_modal() && area.width > 1 {
            let cursor_x = area.x + query_cursor_col.min(width.saturating_sub(1)) as u16;
            search_cursor_pos = Some(Position::new(cursor_x, area.y));
        }
        spans.push(Span::styled(
            query_part.clone(),
            Style::default()
                .fg(theme.accent)
                .bg(bar_bg)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            counter_part.clone(),
            Style::default().fg(counter_color).bg(bar_bg),
        ));
        left_len += display_width(&query_part) + display_width(&counter_part);
        if left_len + display_width(search_hint) + 1 + total_right_chars <= width {
            spans.push(Span::styled(
                search_hint,
                Style::default().fg(theme.muted).bg(bar_bg),
            ));
            left_len += display_width(search_hint);
        }
    } else {
        let left_hint = resolve_status_left_hint(
            state,
            tree_focused,
            inspecting_subagent,
            inspecting_trace,
            active_stage_view,
            active_is_terminal,
            active_id,
            is_busy,
        );

        let avail_for_left_extra = width.saturating_sub(left_len + min_right_reserve);
        let active_notice = state.status_notice();
        let is_error_notice = active_notice
            .as_ref()
            .is_some_and(|n| n.kind == StatusNoticeKind::Error);
        if state.has_copyable_selection() && !is_error_notice {
            let sel_hint = active_selection_hint(state.ui_prefs.keymap.preset);
            let ideal_hint = width.saturating_sub(left_len + total_right_chars + 1);
            let max_hint = ideal_hint.max(12).min(avail_for_left_extra);
            if max_hint > 0 {
                let fitted_hint = truncate_single_line(sel_hint, max_hint);
                left_len += display_width(&fitted_hint);
                spans.push(Span::styled(
                    fitted_hint,
                    Style::default()
                        .fg(theme.accent)
                        .bg(bar_bg)
                        .add_modifier(Modifier::BOLD),
                ));
            }
        } else if let Some(notice) = active_notice {
            let max_notice_inner = avail_for_left_extra.saturating_sub(2);
            if max_notice_inner > 0 {
                let clamped_notice = truncate_single_line(&notice.text, max_notice_inner);
                if !clamped_notice.is_empty() {
                    let notice_text = format!(" {clamped_notice} ");
                    left_len += display_width(&notice_text);
                    let notice_fg = match notice.kind {
                        StatusNoticeKind::Success => theme.success,
                        StatusNoticeKind::Error => theme.error,
                        StatusNoticeKind::Warning => theme.warning,
                        StatusNoticeKind::Info => theme.accent,
                    };
                    spans.push(Span::styled(
                        notice_text,
                        Style::default()
                            .fg(notice_fg)
                            .bg(bar_bg)
                            .add_modifier(Modifier::BOLD),
                    ));
                }
            }
            let remaining_for_hint = width.saturating_sub(left_len + total_right_chars + 4);
            if remaining_for_hint >= 16 {
                let compact_hint =
                    truncate_single_line(&format!("· {left_hint}"), remaining_for_hint);
                left_len += display_width(&compact_hint);
                spans.push(Span::styled(
                    compact_hint,
                    Style::default().fg(theme.muted).bg(bar_bg),
                ));
            }
        } else {
            let ideal_hint = width.saturating_sub(left_len + total_right_chars + 1);
            let max_hint = ideal_hint.max(12).min(avail_for_left_extra);
            if max_hint > 0 {
                let fitted_hint = truncate_single_line(&left_hint, max_hint);
                left_len += display_width(&fitted_hint);
                spans.push(Span::styled(
                    fitted_hint,
                    Style::default().fg(theme.muted).bg(bar_bg),
                ));
            }
        }
    }

    if left_len + 1 + total_right_chars <= width {
        let gap = width - left_len - total_right_chars;
        spans.push(Span::styled(" ".repeat(gap), Style::default().bg(bar_bg)));
        for (idx, seg) in right_segments.into_iter().enumerate() {
            if idx > 0 {
                spans.push(Span::styled(" · ", muted_style));
            }
            spans.push(Span::styled(seg.text, seg.style));
        }
    } else if left_len < width && !right_segments.is_empty() {
        let remaining = width - left_len;
        if remaining >= 2 {
            spans.push(Span::styled(" ", Style::default().bg(bar_bg)));
            let avail = remaining - 1;
            for drop_prio in [2u8, 1u8] {
                while right_segments.len() > 1 && right_segments_width(&right_segments) > avail {
                    let Some(idx) = right_segments.iter().rposition(|s| s.priority == drop_prio)
                    else {
                        break;
                    };
                    right_segments.remove(idx);
                }
            }
            if right_segments_width(&right_segments) > avail {
                for seg in &mut right_segments {
                    if let Some(compact) = seg.compact.take() {
                        seg.text = compact;
                    }
                }
            }
            while right_segments.len() > 1 && right_segments_width(&right_segments) > avail {
                right_segments.pop();
            }
            if let Some(only) = right_segments.first_mut() {
                if display_width(&only.text) > avail {
                    only.text = truncate_single_line(&only.text, avail);
                }
            }
            let final_w = right_segments_width(&right_segments);
            let lead_pad = avail.saturating_sub(final_w);
            if lead_pad > 0 {
                spans.push(Span::styled(
                    " ".repeat(lead_pad),
                    Style::default().bg(bar_bg),
                ));
            }
            for (idx, seg) in right_segments.into_iter().enumerate() {
                if idx > 0 {
                    spans.push(Span::styled(" · ", muted_style));
                }
                spans.push(Span::styled(seg.text, seg.style));
            }
        }
    }

    let widget = Paragraph::new(Line::from(spans)).style(Style::default().bg(bar_bg));
    f.render_widget(widget, area);
    search_cursor_pos
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, TuiServices};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn render_status_line(app: &App, width: u16) -> String {
        let backend = TestBackend::new(width, 1);
        let mut terminal = Terminal::new(backend).unwrap();
        let search = TranscriptSearchState::default();
        let theme = app.ui_prefs.theme_palette.clone();
        terminal
            .draw(|f| {
                let _ = render_status_bar_with_theme(f, f.area(), app, 0, &search, &theme);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        (0..buf.area.width)
            .map(|x| buf[(x, 0)].symbol())
            .collect::<String>()
    }

    #[test]
    fn status_bar_hides_remote_badge_when_none() {
        let none_app = App::new();
        assert!(!render_status_line(&none_app, 120).contains("REMOTE"));
    }

    #[test]
    fn status_bar_renders_remote_badge_for_host() {
        let devbox_app =
            App::with_services(TuiServices::default().with_remote_host(Some("devbox".into())));
        assert!(render_status_line(&devbox_app, 120).contains(" REMOTE devbox "));
    }

    #[test]
    fn status_bar_reads_remote_host_from_services_directly() {
        let services_only = App {
            services: TuiServices::default().with_remote_host(Some("fallback".into())),
            ..App::default()
        };
        assert!(render_status_line(&services_only, 120).contains(" REMOTE fallback "));
    }

    #[test]
    fn status_bar_truncates_long_remote_hostname() {
        let long_host = "very-long-remote-build-hostname-that-exceeds-cap.internal";
        let long_app =
            App::with_services(TuiServices::default().with_remote_host(Some(long_host.into())));
        let rendered_long = render_status_line(&long_app, 120);
        let expected_host = truncate_single_line(long_host, 24);
        assert_eq!(display_width(&expected_host), 24);
        assert!(expected_host.ends_with('…'));
        assert!(rendered_long.contains(&format!(" REMOTE {expected_host} ")));
        assert!(!rendered_long.contains(long_host));
    }
}
