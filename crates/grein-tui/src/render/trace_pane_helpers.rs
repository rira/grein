use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};

use grein_core::{summarize_subagent_children, ExecutionSpan, SpanKind, SpanPhase};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::markdown::WrappableLine;
use crate::render::chrome::{display_width, truncate_single_line};
use crate::render::layout::{contrast_fg_for_bg, theme_text_style};
use crate::render::trace_bars::{format_duration_ms, format_tokens_compact, render_waterfall_bar};
use crate::theme::ThemePalette;

use super::{SpanRowView, TurnGroup};

pub(super) fn phase_color(phase: SpanPhase, theme: &ThemePalette) -> Color {
    match phase {
        SpanPhase::Completed => theme.success,
        SpanPhase::Failed => theme.error,
        SpanPhase::Cancelled | SpanPhase::WaitingPermission => theme.warning,
        _ => theme.accent,
    }
}

fn phase_glyph(phase: SpanPhase) -> &'static str {
    match phase {
        SpanPhase::Completed => "✓",
        SpanPhase::Failed => "✗",
        SpanPhase::Cancelled => "⊘",
        SpanPhase::WaitingPermission => "⏸",
        _ => "●",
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

pub(super) fn format_header_title(
    thread_title: &str,
    turn_count: usize,
    total_duration_ms: u64,
    max_width: usize,
    theme: &ThemePalette,
) -> (Line<'static>, Option<Line<'static>>) {
    let accent_bold = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let bold_text = theme_text_style(theme).add_modifier(Modifier::BOLD);
    let muted = Style::default().fg(theme.muted);
    let clean_title = if thread_title.trim().is_empty() {
        "untitled"
    } else {
        thread_title.trim()
    };
    let stats = format!("{turn_count}t · {}", format_duration_ms(total_duration_ms));
    let full = Line::from(vec![
        Span::raw(" "),
        Span::styled("Stage · ", accent_bold),
        Span::styled("◈ ", accent_bold),
        Span::styled("Trace", bold_text),
        Span::styled(" · ", muted),
        Span::styled(clean_title.to_string(), bold_text),
        Span::styled(format!(" · {stats} · READ-ONLY "), muted),
    ]);
    if full.width() <= max_width {
        return (full, None);
    }
    let badge = Line::from(Span::styled(" READ-ONLY ", muted));
    let avail_for_title = max_width.saturating_sub(
        badge.width() + display_width(" Stage · ◈ Trace ·  · ") + display_width(&stats),
    );
    if avail_for_title >= 6 {
        let left = Line::from(vec![
            Span::raw(" "),
            Span::styled("Stage · ", accent_bold),
            Span::styled("◈ ", accent_bold),
            Span::styled("Trace", bold_text),
            Span::styled(" · ", muted),
            Span::styled(
                truncate_single_line(clean_title, avail_for_title),
                bold_text,
            ),
            Span::styled(format!(" · {stats} "), muted),
        ]);
        return (left, Some(badge));
    }
    let compact = truncate_single_line(
        &format!("Stage · ◈ Trace · {clean_title} · {stats}"),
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

pub(super) fn render_turn_header_line(
    turn: &TurnGroup<'_>,
    expanded: bool,
    selected: bool,
    has_snapshot: bool,
    max_width: usize,
    theme: &ThemePalette,
) -> WrappableLine {
    let arrow = if expanded { "▾ " } else { "▸ " };
    let mut parts = vec![format!(
        "Turn #{} · {}",
        turn.turn_number,
        format_duration_ms(turn.duration_ms)
    )];
    if turn.input_tokens > 0 || turn.output_tokens > 0 {
        parts.push(format!(
            "{} in / {} out",
            format_tokens_compact(turn.input_tokens),
            format_tokens_compact(turn.output_tokens)
        ));
    }
    if turn.subagent_count > 0 {
        parts.push(format!(
            "{} {}",
            turn.subagent_count,
            if turn.subagent_count == 1 {
                "subagent"
            } else {
                "subagents"
            }
        ));
    }
    if turn.wait_count > 0 {
        parts.push(format!(
            "{} {}",
            turn.wait_count,
            if turn.wait_count == 1 {
                "wait"
            } else {
                "waits"
            }
        ));
    }
    let status_phase = turn
        .turn_span
        .map(|s| s.phase)
        .unwrap_or(SpanPhase::Completed);
    let accent_style = Style::default()
        .fg(phase_color(status_phase, theme))
        .add_modifier(Modifier::BOLD);
    let summary_text = truncate_single_line(
        &parts.join(" · "),
        max_width.saturating_sub(if has_snapshot { 8 } else { 4 }),
    );
    let mut line = if selected {
        let sel = selection_row_style(theme);
        let mut spans = vec![
            Span::styled(" ", sel),
            Span::styled(arrow, sel.add_modifier(Modifier::BOLD)),
            Span::styled(summary_text, sel.add_modifier(Modifier::BOLD)),
        ];
        if has_snapshot {
            spans.push(Span::styled(" · ⟲", sel.add_modifier(Modifier::BOLD)));
        }
        Line::from(spans).style(sel)
    } else {
        let mut spans = vec![
            Span::raw(" "),
            Span::styled(arrow, accent_style),
            Span::styled(
                summary_text,
                theme_text_style(theme).add_modifier(Modifier::BOLD),
            ),
        ];
        if has_snapshot {
            spans.push(Span::styled(
                " · ⟲",
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        Line::from(spans)
    };
    if selected {
        let pad = max_width.saturating_sub(line.width());
        if pad > 0 {
            line.spans
                .push(Span::styled(" ".repeat(pad), selection_row_style(theme)));
        }
    }
    WrappableLine::plain(line)
}

fn span_label(span: &ExecutionSpan) -> String {
    let raw = span.name.trim();
    if raw.is_empty() {
        return span.kind.as_str().to_string();
    }
    if span.kind == SpanKind::WaitPermission && !raw.to_ascii_lowercase().starts_with("wait") {
        format!("wait: {raw}")
    } else {
        raw.to_string()
    }
}

pub(super) fn render_span_waterfall_line(
    view: &SpanRowView<'_>,
    selected: bool,
    has_snapshot: bool,
    now_ms: u64,
    max_width: usize,
    theme: &ThemePalette,
) -> WrappableLine {
    let span = view.span;
    let connector = match (view.depth, view.parent_is_last, view.is_last) {
        (0, _, true) => " └─ ",
        (0, _, false) => " ├─ ",
        (_, true, true) => "    └─ ",
        (_, true, false) => "    ├─ ",
        (_, false, true) => " │  └─ ",
        (_, false, false) => " │  ├─ ",
    };
    let fold_glyph = match (span.kind == SpanKind::Subagent, view.subagent_expanded) {
        (true, true) => "▾ ",
        (true, false) => "▸ ",
        (false, _) => "",
    };
    let bar_w = if max_width >= 75 {
        (max_width / 4).clamp(14, 24)
    } else if max_width >= 48 {
        10
    } else if max_width >= 32 {
        6
    } else {
        0
    };
    let label_w = if max_width >= 75 {
        (max_width / 4).clamp(16, 24)
    } else {
        (max_width / 3).clamp(10, 16)
    };

    let label = truncate_single_line(&format!("{fold_glyph}{}", span_label(span)), label_w);
    let label_pad = label_w.saturating_sub(display_width(&label));
    let end_ms = span.ended_at_ms.unwrap_or(now_ms);
    let dur_str = format!("{:>7}", format_duration_ms(span.duration_ms(now_ms)));
    let (bar_start, bar_len, bar_rendered) = render_waterfall_bar(
        view.turn_start_ms,
        view.turn_span_ms,
        span.started_at_ms,
        end_ms,
        bar_w,
        !span.phase.is_terminal(),
    );

    let summary_raw = if span.kind == SpanKind::Subagent && !view.subagent_expanded {
        summarize_subagent_children(view.subagent_children)
    } else if let Some(text) = span
        .summary
        .as_deref()
        .or(span.error.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        format!("{text} {}", phase_glyph(span.phase))
    } else {
        phase_glyph(span.phase).to_string()
    };

    let snap_w = if has_snapshot { 2 } else { 0 };
    let fixed_w = display_width(connector)
        + label_w
        + if bar_w > 0 { bar_w + 4 } else { 2 }
        + display_width(&dur_str)
        + snap_w
        + 2;
    let summary_budget = max_width.saturating_sub(fixed_w);
    let summary = if summary_budget >= 2 {
        truncate_single_line(&summary_raw, summary_budget)
    } else {
        String::new()
    };

    let p_color = phase_color(span.phase, theme);
    let muted = Style::default().fg(theme.muted);
    let sel_style = selection_row_style(theme);
    let style_for = |base: Style| if selected { sel_style } else { base };

    let mut spans = vec![
        Span::styled(connector, style_for(muted)),
        Span::styled(
            label,
            style_for(theme_text_style(theme).add_modifier(Modifier::BOLD)),
        ),
    ];
    if label_pad > 0 {
        spans.push(Span::styled(" ".repeat(label_pad), style_for(muted)));
    }
    if bar_w > 0 {
        let chars: Vec<char> = bar_rendered.chars().collect();
        let lead: String = chars[..bar_start].iter().collect();
        let fill: String = chars[bar_start..bar_start + bar_len].iter().collect();
        let tail: String = chars[bar_start + bar_len..].iter().collect();
        spans.push(Span::styled(" │", style_for(muted)));
        if !lead.is_empty() {
            spans.push(Span::styled(lead, style_for(muted)));
        }
        spans.push(Span::styled(
            fill,
            if selected {
                sel_style.fg(p_color)
            } else {
                Style::default().fg(p_color)
            },
        ));
        if !tail.is_empty() {
            spans.push(Span::styled(tail, style_for(muted)));
        }
        spans.push(Span::styled("│ ", style_for(muted)));
    } else {
        spans.push(Span::styled("  ", style_for(muted)));
    }
    spans.push(Span::styled(dur_str, style_for(muted)));
    if has_snapshot {
        let badge_style = if selected {
            sel_style.add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        };
        spans.push(Span::styled(" ⟲", badge_style));
    }
    if !summary.is_empty() {
        spans.push(Span::styled("  ", style_for(muted)));
        let sum_style = if selected {
            sel_style
        } else if span.phase == SpanPhase::Failed {
            Style::default().fg(theme.error)
        } else {
            muted
        };
        spans.push(Span::styled(summary, sum_style));
    }

    let mut line = Line::from(spans);
    if selected {
        line = line.style(sel_style);
        let pad = max_width.saturating_sub(line.width());
        if pad > 0 {
            line.spans.push(Span::styled(" ".repeat(pad), sel_style));
        }
    }
    WrappableLine::plain(line)
}

fn is_rfc3986_path_unreserved_or_slash(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/')
}

fn percent_encode_file_path(path: &str, preserve_valid_escapes: bool) -> String {
    let bytes = path.as_bytes();
    let mut out = String::with_capacity(bytes.len() + 8);
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if preserve_valid_escapes
            && b == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            out.push('%');
            out.push((bytes[i + 1] as char).to_ascii_uppercase());
            out.push((bytes[i + 2] as char).to_ascii_uppercase());
            i += 3;
            continue;
        }
        if is_rfc3986_path_unreserved_or_slash(b) {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
        i += 1;
    }
    out
}

fn normalize_lexical_abs_path(path: &Path) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(seg) => {
                let s = seg.to_str()?;
                if !s.is_empty() {
                    parts.push(s.to_string());
                }
            }
            Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!("/{}", parts.join("/")))
}

pub(in crate::render) fn file_url_for_path(raw: &str, thread_cwd: Option<&str>) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    if let Some(after_scheme) = trimmed
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("file://"))
        .and_then(|_| trimmed.get(7..))
    {
        let rest = after_scheme
            .strip_prefix("localhost")
            .filter(|r| r.is_empty() || r.starts_with('/'))
            .unwrap_or(after_scheme);
        if !rest.starts_with('/') {
            return None;
        }
        let normalized = normalize_lexical_abs_path(Path::new(rest))?;
        return Some(format!(
            "file://{}",
            percent_encode_file_path(&normalized, true)
        ));
    }
    if matches!(trimmed, "." | "./" | ".." | "../")
        || trimmed.ends_with("/.")
        || trimmed.ends_with("/..")
    {
        return None;
    }
    let abs_path = if Path::new(trimmed).is_absolute() {
        PathBuf::from(trimmed)
    } else {
        let cwd = thread_cwd.map(str::trim).filter(|c| !c.is_empty())?;
        let cwd_path = Path::new(cwd);
        if !cwd_path.is_absolute() {
            return None;
        }
        cwd_path.join(trimmed)
    };
    let normalized = normalize_lexical_abs_path(&abs_path)?;
    Some(format!(
        "file://{}",
        percent_encode_file_path(&normalized, false)
    ))
}
