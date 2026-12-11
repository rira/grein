use crate::app::{AppState, SidebarView};
use crate::engine_port::{SubagentSnapshot, SubagentStatus};
use crate::keymap::{BindableAction, KeyChord};
use crate::search::{SearchDirection, TranscriptSearchState};
use crate::status::now_epoch_ms;
use crate::theme::ThemePalette;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use super::layout::rounded_block;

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
    let sanitized: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    UnicodeTextDisplayMetrics.truncate_with_ellipsis(&sanitized, max_width)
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
    let now_ms = now_epoch_ms();
    let mut lines: Vec<Line<'static>> = Vec::new();
    for sa in subagents.iter().take(5) {
        let (glyph, color, default_act) = match sa.status {
            SubagentStatus::Running => ("●", theme.warning, "working"),
            SubagentStatus::Completed => ("✓", theme.success, "done"),
            SubagentStatus::Failed => ("✖", theme.error, "failed"),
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
                Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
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
            Style::default().fg(theme.text),
        ));
        lines.push(Line::from(spans));
    }

    if subagents.len() > 5 {
        let overflow = subagents.len() - 5;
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

fn pair_hint_segment(a: Option<String>, b: Option<String>, suffix: &str) -> Option<String> {
    match (a, b) {
        (Some(x), Some(y)) => Some(format!("{x}/{y} {suffix}")),
        (Some(x), None) | (None, Some(x)) => Some(format!("{x} {suffix}")),
        (None, None) => None,
    }
}

fn join_hint_segments(segments: Vec<Option<String>>) -> String {
    segments
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

fn format_write_status_hints(
    state: &AppState,
    active_is_terminal: bool,
    terminal_exited: bool,
    is_busy: bool,
) -> String {
    let km = &state.ui_prefs.keymap;
    let manage_key = km
        .chords_for(BindableAction::EnterManageMode)
        .first()
        .map(KeyChord::display_label)
        .unwrap_or_else(|| "Ctrl+G".to_string());
    if state.ui_prefs.chrome_visibility.compact_hints {
        if active_is_terminal {
            if terminal_exited {
                return format!("exited · Enter restart · {manage_key} manage");
            }
            return format!("{manage_key} manage");
        }
        if is_busy {
            return format!("Esc cancel · {manage_key} manage");
        }
        return format!("{manage_key} manage · /:help");
    }
    let first_chord = |action: BindableAction| -> Option<String> {
        km.chords_for(action).first().map(KeyChord::display_label)
    };
    let palette_segment = match first_chord(BindableAction::CommandPalette) {
        Some(p) => format!("{p} palette"),
        None => format!("{manage_key} : palette"),
    };
    let zoom_segment = match first_chord(BindableAction::ToggleZoom) {
        Some(z) => format!("{z} sidebar"),
        None => format!("{manage_key} z sidebar"),
    };
    let scroll_up_key = first_chord(BindableAction::ScrollUp);
    let scroll_down_key = first_chord(BindableAction::ScrollDown);
    let prev_sib_key = first_chord(BindableAction::PrevSibling);
    let next_sib_key = first_chord(BindableAction::NextSibling);
    let tree_segment = if [
        BindableAction::TreeUp,
        BindableAction::TreeDown,
        BindableAction::TreeParent,
        BindableAction::TreeChild,
    ]
    .into_iter()
    .all(|a| km.is_default_chords(a))
    {
        Some("Shift+↑/↓/←/→".to_string())
    } else {
        let custom: Vec<String> = [
            first_chord(BindableAction::TreeUp),
            first_chord(BindableAction::TreeDown),
            first_chord(BindableAction::TreeParent),
            first_chord(BindableAction::TreeChild),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!custom.is_empty()).then(|| custom.join("/"))
    };

    if active_is_terminal {
        if terminal_exited {
            return format!("exited · Enter restart · Esc/{manage_key} manage");
        }
        return join_hint_segments(vec![
            Some(format!("{manage_key} manage")),
            Some(palette_segment),
            Some(zoom_segment),
            pair_hint_segment(scroll_up_key, scroll_down_key, "scroll"),
            Some(format!("{manage_key} 1..9 root")),
        ]);
    }

    if is_busy {
        return join_hint_segments(vec![
            Some("Esc cancel".to_string()),
            Some(format!("{manage_key} manage")),
            Some(zoom_segment),
        ]);
    }

    let scroll_segment = pair_hint_segment(scroll_up_key, scroll_down_key, "scroll")
        .or_else(|| Some("PgUp/PgDn scroll".to_string()));
    let nav_segment = pair_hint_segment(prev_sib_key, next_sib_key, "sibling").or(tree_segment);

    join_hint_segments(vec![
        Some(format!("{manage_key} manage")),
        Some(palette_segment),
        Some(zoom_segment),
        scroll_segment,
        nav_segment,
        Some("/:help".to_string()),
    ])
}

fn is_error_status_notice(notice: &str) -> bool {
    notice.starts_with("Error:")
        || notice.starts_with("✖ ")
        || notice.contains("failed")
        || notice.starts_with("Unknown ")
        || notice.starts_with("Cannot ")
}

fn active_selection_hint(preset: crate::keymap::KeymapPreset) -> &'static str {
    match preset {
        crate::keymap::KeymapPreset::MacOs => "Selection active · Ctrl+C copy · Esc clear",
        crate::keymap::KeymapPreset::Standard => {
            "Selection active · Ctrl+Shift+C / Ctrl+C copy · Esc clear"
        }
    }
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
        .thread_store.thread_meta
        .get(active_id)
        .is_some_and(|m| m.kind == grein_core::ThreadKind::Group);
    let tree_focused = state.interaction.focused_pane == crate::app::PaneFocus::Tree;

    let status = state
        .thread_store.thread_statuses
        .get(active_id)
        .map(String::as_str)
        .unwrap_or("idle");
    let active_tool = state
        .thread_store.thread_active_tool
        .get(active_id)
        .and_then(|t| t.as_deref())
        .filter(|t| !t.trim().is_empty());
    let thought = state
        .thread_store.thread_thoughts
        .get(active_id)
        .map(String::as_str)
        .filter(|t| !t.trim().is_empty());

    let is_busy = !active_is_terminal
        && !active_is_group
        && (matches!(status, "streaming" | "executing" | "thinking")
            || active_tool.is_some()
            || thought.is_some());

    let (pill_text, pill_bg, pill_fg) = if tree_focused {
        match state.worktree_panel.sidebar_view {
            SidebarView::Grein => {
                if active_is_group {
                    (
                        " MANAGE · GROUP ",
                        theme.pill_manage_bg,
                        theme.pill_manage_fg,
                    )
                } else {
                    (
                        " MANAGE · GREIN ",
                        theme.pill_manage_bg,
                        theme.pill_manage_fg,
                    )
                }
            }
            SidebarView::Worktrees => (
                " MANAGE · WORKTREES ",
                theme.pill_manage_bg,
                theme.pill_manage_fg,
            ),
        }
    } else if active_is_group {
        (" GROUP ", theme.pill_manage_bg, theme.pill_manage_fg)
    } else if active_is_terminal {
        (" WRITE · SHELL ", theme.pill_write_bg, theme.pill_write_fg)
    } else {
        (" WRITE · AGENT ", theme.pill_write_bg, theme.pill_write_fg)
    };

    let sa_label = if subagent_count == 1 {
        "1 subagent".to_string()
    } else {
        format!("{subagent_count} subagents")
    };

    let vis = &state.ui_prefs.chrome_visibility;
    let muted_style = Style::default().fg(theme.muted).bg(bar_bg);
    let mut right_segments: Vec<(String, Style)> = Vec::new();
    if !state.ui_prefs.mouse_capture {
        right_segments.push((
            "mouse:off".to_string(),
            Style::default().fg(theme.warning).bg(bar_bg),
        ));
    }
    if state.split.is_split() {
        let split_badge = match state.split.layout {
            crate::split::SplitLayout::Single => "split 1",
            crate::split::SplitLayout::TwoEqual => "split 2",
            crate::split::SplitLayout::ThreeLeftOneRightTwo => "split 1+2",
            crate::split::SplitLayout::ThreeLeftTwoRightOne => "split 2+1",
            crate::split::SplitLayout::FourGrid => "split 2×2",
        };
        right_segments.push((
            split_badge.to_string(),
            Style::default().fg(theme.accent).bg(bar_bg),
        ));
    }

    let show_subagents = !active_is_group
        && vis.show_subagents
        && !(vis.hide_zero_subagents && subagent_count == 0);
    if active_is_group {
        right_segments.push(("group".to_string(), muted_style));
    } else if show_subagents {
        right_segments.push((sa_label.clone(), muted_style));
    }

    let total_right_chars: usize = right_segments
        .iter()
        .map(|(s, _)| display_width(s))
        .sum::<usize>()
        + right_segments.len().saturating_sub(1) * 3;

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
    if state.daemon_disconnected.is_some() {
        let badge = if width >= 80 {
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
    let tail_subagent = (show_subagents && subagent_count > 0 && right_segments.len() > 1)
        .then(|| format!(" · {sa_label}"));
    let mut min_right_reserve = if show_subagents && subagent_count > 0 {
        (display_width(&sa_label) + 4).min(total_right_chars + 3)
    } else {
        0
    };
    if !state.ui_prefs.mouse_capture {
        min_right_reserve = min_right_reserve.max(display_width("mouse:off") + 2);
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
            theme.warning
        };
        let query_end_col = left_len + display_width(&query_part);
        if search.editing && !state.has_active_modal() && area.width > 1 {
            let cursor_x = area.x + query_end_col.min(width.saturating_sub(1)) as u16;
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
        let left_hint = if tree_focused {
            match state.worktree_panel.sidebar_view {
                SidebarView::Grein => {
                    "[↵]write [a]gent [f]ork [s]hell [p]in [w]pane [r]ename [d]el [z]oom  : cmd  ? help"
                        .to_string()
                }
                SidebarView::Worktrees => {
                    "[↵]attach [n]ew [s]hell [r]efresh [d]el [z]oom  / filter  p/: cmd  ? help"
                        .to_string()
                }
            }
        } else {
            format_write_status_hints(
                state,
                active_is_terminal,
                state.terminal_exit_code(active_id).is_some(),
                is_busy,
            )
        };

        let avail_for_left_extra = width.saturating_sub(left_len + min_right_reserve);
        let is_error_notice = state
            .interaction.status_notice
            .as_deref()
            .is_some_and(is_error_status_notice);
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
        } else if let Some(notice) = state.interaction.status_notice.as_deref() {
            let max_notice_inner = avail_for_left_extra.saturating_sub(2);
            if max_notice_inner > 0 {
                let clamped_notice = truncate_single_line(notice, max_notice_inner);
                if !clamped_notice.is_empty() {
                    let notice_text = format!(" {clamped_notice} ");
                    left_len += display_width(&notice_text);
                    let notice_fg = if clamped_notice.starts_with("✓ ")
                        || clamped_notice.starts_with("Copied ")
                        || clamped_notice.starts_with("Joined ")
                        || clamped_notice.starts_with("Resumed:")
                        || clamped_notice.starts_with("Expanded ")
                        || clamped_notice.starts_with("Collapsed ")
                        || clamped_notice.starts_with("Sidebar ")
                        || clamped_notice.starts_with("Switched ")
                        || clamped_notice.starts_with("Worktree ready:")
                        || clamped_notice.starts_with("Deleted worktree:")
                        || clamped_notice.starts_with("Set ")
                        || clamped_notice.starts_with("Reconnected ")
                    {
                        theme.success
                    } else if is_error_status_notice(&clamped_notice) {
                        theme.error
                    } else {
                        theme.warning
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
            let remaining_for_hint =
                width.saturating_sub(left_len + total_right_chars + 4);
            if remaining_for_hint >= 16 {
                let compact_hint = truncate_single_line(&format!("· {left_hint}"), remaining_for_hint);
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
        for (idx, (text, style)) in right_segments.into_iter().enumerate() {
            if idx > 0 {
                spans.push(Span::styled(" · ", muted_style));
            }
            spans.push(Span::styled(text, style));
        }
    } else if left_len < width {
        let remaining = width - left_len;
        if remaining >= 2 {
            spans.push(Span::styled(" ", Style::default().bg(bar_bg)));
            let avail = remaining - 1;
            if let Some(ref tail) = tail_subagent {
                let tail_chars = display_width(tail);
                if avail >= tail_chars + 2 {
                    let head_joined = right_segments[..right_segments.len() - 1]
                        .iter()
                        .map(|(s, _)| s.as_str())
                        .collect::<Vec<_>>()
                        .join(" · ");
                    let head_trunc = truncate_single_line(&head_joined, avail - tail_chars);
                    let used = display_width(&head_trunc) + tail_chars;
                    spans.push(Span::styled(head_trunc, muted_style));
                    spans.push(Span::styled(tail.clone(), muted_style));
                    let pad = avail.saturating_sub(used);
                    if pad > 0 {
                        spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bar_bg)));
                    }
                } else {
                    let compact_sa = format!("· {sa_label}");
                    let candidate = if avail >= display_width(&compact_sa) {
                        compact_sa
                    } else {
                        truncate_single_line(&sa_label, avail)
                    };
                    let pad = avail.saturating_sub(display_width(&candidate));
                    spans.push(Span::styled(candidate, muted_style));
                    if pad > 0 {
                        spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bar_bg)));
                    }
                }
            } else {
                let full_right = right_segments
                    .iter()
                    .map(|(s, _)| s.as_str())
                    .collect::<Vec<_>>()
                    .join(" · ");
                let compact_right = truncate_single_line(&full_right, avail);
                let pad = avail.saturating_sub(display_width(&compact_right));
                spans.push(Span::styled(compact_right, muted_style));
                if pad > 0 {
                    spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bar_bg)));
                }
            }
        }
    }

    let widget = Paragraph::new(Line::from(spans)).style(Style::default().bg(bar_bg));
    f.render_widget(widget, area);
    search_cursor_pos
}
