use crate::app::AppState;
use crate::engine_port::SubagentStatus;
use crate::theme::ThemePalette;
use crate::transcript::format_compact_tokens;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::chrome::{
    display_width, format_status_git_branch, tail_single_line, truncate_single_line, SPINNER_FRAMES,
};
use super::layout::theme_text_style;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DropTier {
    Critical,
    High,
    Medium,
    Lowest,
}

struct TelemetrySegment {
    text: String,
    style: Style,
    tier: DropTier,
    compact_fallback: Option<String>,
}

fn git_branch_segment(
    state: &AppState,
    thread_id: &str,
    theme: &ThemePalette,
) -> Option<TelemetrySegment> {
    if !state.ui_prefs.chrome_visibility.show_git_branch {
        return None;
    }
    let meta = state.thread_store.thread_meta.get(thread_id)?;
    let branch = meta
        .git_branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())?;
    let formatted = format_status_git_branch(branch);
    let raw = if meta.git_dirty > 0 {
        format!("⎇ {formatted}*")
    } else {
        format!("⎇ {formatted}")
    };
    let color = if meta.git_dirty > 0 {
        theme.dirty
    } else {
        theme.accent
    };
    Some(TelemetrySegment {
        text: truncate_single_line(&raw, 28),
        style: Style::default().fg(color),
        tier: DropTier::Medium,
        compact_fallback: None,
    })
}

fn segments_total_width(segments: &[TelemetrySegment]) -> usize {
    if segments.is_empty() {
        return 0;
    }
    2 + segments
        .iter()
        .map(|seg| display_width(&seg.text))
        .sum::<usize>()
        + (segments.len() - 1) * 3
}

fn fit_segments_to_budget(
    mut segments: Vec<TelemetrySegment>,
    border_width: u16,
    theme: &ThemePalette,
) -> Option<Line<'static>> {
    let budget = border_width.saturating_sub(2) as usize;
    if budget < 4 || segments.is_empty() {
        return None;
    }

    for tier in [DropTier::Lowest, DropTier::Medium, DropTier::High] {
        while segments_total_width(&segments) > budget {
            let Some(idx) = segments.iter().position(|seg| seg.tier == tier) else {
                break;
            };
            segments.remove(idx);
        }
    }

    if segments_total_width(&segments) > budget {
        for seg in &mut segments {
            if let Some(compact) = seg.compact_fallback.take() {
                seg.text = compact;
            }
        }
    }

    while segments.len() > 1 && segments_total_width(&segments) > budget {
        segments.pop();
    }

    if segments_total_width(&segments) > budget {
        if let Some(only) = segments.first_mut() {
            let clipped = truncate_single_line(&only.text, budget.saturating_sub(2));
            if clipped.is_empty() {
                return None;
            }
            only.text = clipped;
        }
    }

    if segments.is_empty() {
        return None;
    }

    let sep_style = Style::default().fg(theme.muted);
    let mut spans = Vec::with_capacity(segments.len() * 2 + 1);
    spans.push(Span::raw(" "));
    for (idx, seg) in segments.into_iter().enumerate() {
        if idx > 0 {
            spans.push(Span::styled(" · ", sep_style));
        }
        spans.push(Span::styled(seg.text, seg.style));
    }
    spans.push(Span::raw(" "));
    Some(Line::from(spans))
}

/// Formats per-agent telemetry for the Composer or unfocused Agent Transcript bottom border.
pub fn format_agent_footer_line(
    state: &AppState,
    thread_id: &str,
    border_width: u16,
    theme: &ThemePalette,
) -> Option<Line<'static>> {
    if state.is_group_thread(thread_id) {
        return None;
    }
    let vis = &state.ui_prefs.chrome_visibility;
    let mut segments: Vec<TelemetrySegment> = Vec::new();

    if let Some(branch_seg) = git_branch_segment(state, thread_id, theme) {
        segments.push(branch_seg);
    }

    if vis.show_provider {
        if let Some(provider) = state
            .thread_store.thread_meta
            .get(thread_id)
            .and_then(|m| m.agent_provider.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            segments.push(TelemetrySegment {
                text: truncate_single_line(provider, 20),
                style: Style::default().fg(theme.accent),
                tier: DropTier::Medium,
                compact_fallback: None,
            });
        }
    }

    let (model_opt, mode_opt, effort_opt) = state
        .thread_store.thread_agent_meta
        .get(thread_id)
        .map(|(m, md, ef)| (m.as_deref(), md.as_deref(), ef.as_deref()))
        .unwrap_or((None, None, None));

    if vis.show_mode {
        if let Some(mode) = mode_opt
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("agent"))
        {
            segments.push(TelemetrySegment {
                text: mode.to_string(),
                style: Style::default().fg(theme.accent_secondary),
                tier: DropTier::High,
                compact_fallback: None,
            });
        }
    }

    if vis.show_model {
        if let Some(model) = model_opt
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        {
            segments.push(TelemetrySegment {
                text: model.to_string(),
                style: theme_text_style(theme),
                tier: DropTier::High,
                compact_fallback: None,
            });
        }
    }

    if vis.show_effort {
        if let Some(effort) = effort_opt.map(str::trim).filter(|s| !s.is_empty()) {
            segments.push(TelemetrySegment {
                text: effort.to_string(),
                style: Style::default().fg(theme.muted),
                tier: DropTier::Lowest,
                compact_fallback: None,
            });
        }
    }

    let status = state
        .thread_store.thread_statuses
        .get(thread_id)
        .map(String::as_str)
        .unwrap_or("idle");
    let active_tool = state
        .thread_store.thread_active_tool
        .get(thread_id)
        .and_then(|t| t.as_deref())
        .filter(|t| !t.trim().is_empty());
    let thought = state
        .thread_store.thread_thoughts
        .get(thread_id)
        .map(String::as_str)
        .filter(|t| !t.trim().is_empty());
    let spin = SPINNER_FRAMES[(state.tick_count as usize) % SPINNER_FRAMES.len()];

    let (live_status, status_color, compact_status) = if let Some(tool) = active_tool {
        (
            format!("{spin} tool: {tool}"),
            theme.accent,
            Some(format!("{spin} tool")),
        )
    } else if let Some(th) = thought {
        let preview = tail_single_line(th, 24);
        (
            format!("{spin} thinking: {preview}"),
            theme.accent,
            Some(format!("{spin} thinking")),
        )
    } else {
        match status {
            "thinking" => (format!("{spin} thinking"), theme.accent, None),
            "executing" => (format!("{spin} executing"), theme.accent, None),
            "streaming" => (format!("{spin} streaming"), theme.accent, None),
            "error" => ("⚠ error".to_string(), theme.error, None),
            "permission" | "permission_required" => {
                ("⚠ permission".to_string(), theme.error, None)
            }
            _ => ("✓ idle".to_string(), theme.success, None),
        }
    };

    segments.push(TelemetrySegment {
        text: live_status,
        style: Style::default().fg(status_color),
        tier: DropTier::Critical,
        compact_fallback: compact_status,
    });

    if state.split.is_split() && vis.show_footer_subagents {
        if let Some(subagents) = state
            .thread_store
            .thread_subagents
            .get(thread_id)
            .filter(|s| !s.is_empty())
        {
            let total = subagents.len();
            let running = subagents
                .iter()
                .filter(|s| s.status == SubagentStatus::Running)
                .count();
            let failed = subagents
                .iter()
                .filter(|s| s.status == SubagentStatus::Failed)
                .count();
            let (text, color) = if running > 0 {
                let label = if running == total {
                    format!("{spin} {running} sub")
                } else {
                    format!("{spin} {running}/{total} sub")
                };
                (label, theme.accent)
            } else if failed > 0 {
                (format!("✗ {failed} sub"), theme.error)
            } else {
                (format!("✓ {total} sub"), theme.success)
            };
            segments.push(TelemetrySegment {
                text,
                style: Style::default().fg(color),
                tier: DropTier::Critical,
                compact_fallback: Some(format!("{total}s")),
            });
        }
    }

    if vis.show_context_usage {
        if let Some(usage) = state
            .thread_store.thread_context_usage
            .get(thread_id)
            .copied()
            .filter(|u| u.window_tokens > 0)
        {
            let pct = usage.percent();
            let used_fmt = format_compact_tokens(usage.used_tokens);
            let win_fmt = format_compact_tokens(usage.window_tokens);
            let ctx_style = if pct >= 90 {
                Style::default()
                    .fg(theme.error)
                    .add_modifier(Modifier::BOLD)
            } else if pct >= 70 {
                Style::default().fg(theme.warning)
            } else {
                Style::default().fg(theme.muted)
            };
            segments.push(TelemetrySegment {
                text: format!("ctx {used_fmt}/{win_fmt} ({pct}%)"),
                style: ctx_style,
                tier: DropTier::Critical,
                compact_fallback: None,
            });
        }
    }

    fit_segments_to_budget(segments, border_width, theme)
}

/// Formats per-shell telemetry for the embedded Terminal pane bottom border.
pub fn format_shell_footer_line(
    state: &AppState,
    thread_id: &str,
    border_width: u16,
    theme: &ThemePalette,
) -> Option<Line<'static>> {
    let mut segments: Vec<TelemetrySegment> = Vec::new();
    let muted_style = Style::default().fg(theme.muted);

    if let Some(branch_seg) = git_branch_segment(state, thread_id, theme) {
        segments.push(branch_seg);
    }

    let exit_seg = match state.terminal_exit_code(thread_id) {
        Some(Some(0)) => Some(("✓ exit 0".to_string(), muted_style)),
        Some(Some(code)) => Some((format!("✗ exit {code}"), Style::default().fg(theme.error))),
        Some(None) => Some(("✓ exited".to_string(), muted_style)),
        None => None,
    };
    let scroll_seg = state
        .thread_store.pty_screens
        .get(thread_id)
        .filter(|s| s.scrollback_offset > 0)
        .map(|s| {
            (
                format!("[scroll -{}]", s.scrollback_offset),
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            )
        });

    let shell_tier = if exit_seg.is_some() || scroll_seg.is_some() {
        DropTier::Lowest
    } else {
        DropTier::Critical
    };
    segments.push(TelemetrySegment {
        text: "shell".to_string(),
        style: muted_style,
        tier: shell_tier,
        compact_fallback: None,
    });

    let shell_label = state.cached_shell_label();
    if !shell_label.trim().is_empty() {
        segments.push(TelemetrySegment {
            text: shell_label.to_string(),
            style: muted_style,
            tier: DropTier::High,
            compact_fallback: None,
        });
    }

    if let Some((exit_text, exit_style)) = exit_seg {
        segments.push(TelemetrySegment {
            text: exit_text,
            style: exit_style,
            tier: DropTier::Critical,
            compact_fallback: None,
        });
    }

    if let Some((scroll_text, scroll_style)) = scroll_seg {
        segments.push(TelemetrySegment {
            text: scroll_text,
            style: scroll_style,
            tier: DropTier::Critical,
            compact_fallback: None,
        });
    }

    fit_segments_to_budget(segments, border_width, theme)
}

/// Concise footer guidance for an exited PTY shell pane.
pub fn format_exited_shell_hint_line(
    available_width: u16,
    theme: &ThemePalette,
) -> Option<Line<'static>> {
    let text = if available_width >= 48 {
        " [Enter] restart · j/k/PgUp/PgDn scroll · Esc tree "
    } else if available_width >= 30 {
        " [Enter] restart · j/k scroll "
    } else if available_width >= 18 {
        " [Enter] restart "
    } else {
        return None;
    };
    Some(Line::from(Span::styled(
        text.to_string(),
        Style::default().fg(theme.muted),
    )))
}
