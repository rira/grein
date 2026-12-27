use crate::markdown::WrappableLine;
use crate::theme::ThemePalette;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::render::{
    clean_summary, display_width, format_line_count_label, normalize_single_line,
    shell_output_line_count, trim_trailing_newlines, trimmed_line_count, truncate_spans_to_width,
    truncate_to_display_width, ToolCallView,
};
use super::TranscriptBlock;

pub(super) fn render_tool_call_group(
    blocks: &[TranscriptBlock],
    width: usize,
    theme: &ThemePalette,
    out: &mut Vec<Line<'static>>,
) {
    let count = blocks.len();
    let any_error = blocks
        .iter()
        .any(|b| matches!(b, TranscriptBlock::ToolCall { is_error: true, .. }));
    let (status_glyph, status_color) = if any_error {
        ("✗", theme.error)
    } else {
        ("✓", theme.success)
    };
    let labels: Vec<String> = blocks
        .iter()
        .filter_map(|b| match b {
            TranscriptBlock::ToolCall {
                tool_name, summary, ..
            } => {
                let raw = clean_summary(summary.as_deref()).unwrap_or(tool_name.as_str());
                let norm = normalize_single_line(raw);
                (!norm.is_empty()).then_some(norm)
            }
            _ => None,
        })
        .collect();
    let details = labels.join(", ");

    let min_start = blocks
        .iter()
        .filter_map(|b| match b {
            TranscriptBlock::ToolCall { started_at_ms, .. } => *started_at_ms,
            _ => None,
        })
        .min();
    let max_end = blocks
        .iter()
        .filter_map(|b| match b {
            TranscriptBlock::ToolCall {
                completed_at_ms, ..
            } => *completed_at_ms,
            _ => None,
        })
        .max();
    let elapsed_label = match (min_start, max_end) {
        (Some(start), Some(end)) if end >= start => {
            Some(crate::render::format_elapsed_ms(start, end))
        }
        _ => None,
    };

    let count_label = format!("{count} tool calls");
    let suffix = match elapsed_label {
        Some(ref elapsed) => format!(" · {elapsed}  [Ctrl+O]"),
        None => "  [Ctrl+O]".to_string(),
    };

    let mut spans = vec![
        Span::styled("▶ ", Style::default().fg(theme.muted)),
        Span::styled(status_glyph, Style::default().fg(status_color)),
        Span::raw(" "),
        Span::styled(
            count_label.clone(),
            crate::render::theme_text_style(theme).add_modifier(Modifier::BOLD),
        ),
    ];

    if !details.is_empty() {
        let fixed_w = 2
            + display_width(status_glyph)
            + 1
            + display_width(&count_label)
            + display_width(&suffix);
        if width == 0 {
            spans.push(Span::styled(
                format!(" ({details})"),
                Style::default().fg(theme.muted),
            ));
        } else {
            let detail_budget = width.saturating_sub(fixed_w + 3);
            if detail_budget >= 3 {
                let clipped = truncate_to_display_width(&details, detail_budget);
                spans.push(Span::styled(
                    format!(" ({clipped})"),
                    Style::default().fg(theme.muted),
                ));
            }
        }
    }

    spans.push(Span::styled(suffix, Style::default().fg(theme.muted)));
    out.push(truncate_spans_to_width(spans, width));
}

pub(super) fn render_tool_call(
    view: ToolCallView<'_>,
    width: usize,
    theme: &ThemePalette,
    out: &mut Vec<WrappableLine>,
) {
    let ToolCallView {
        tool_name,
        summary,
        output,
        completed,
        is_error,
        collapsed,
        started_at_ms,
        completed_at_ms,
        live_status,
    } = view;
    let summary = clean_summary(summary);
    if !completed {
        let mut suffix = String::new();
        if let Some(st) = clean_summary(live_status) {
            suffix.push_str(&format!(" · {st}"));
        }
        if let Some(start) = started_at_ms {
            let elapsed = crate::render::format_elapsed_ms(start, crate::status::now_epoch_ms());
            suffix.push_str(&format!(" · {elapsed}"));
        }
        let head = format!("⚙ {tool_name}");
        let mut spans = vec![Span::styled(
            head.clone(),
            Style::default().fg(theme.accent),
        )];
        if let Some(sum) = summary {
            if width == 0 {
                spans.push(Span::styled(
                    format!(" ({sum})"),
                    Style::default().fg(theme.muted),
                ));
            } else {
                let fixed_w = display_width(&head) + display_width(&suffix);
                let budget = width.saturating_sub(fixed_w + 3);
                if budget >= 3 {
                    let clipped = truncate_to_display_width(sum, budget);
                    spans.push(Span::styled(
                        format!(" ({clipped})"),
                        Style::default().fg(theme.muted),
                    ));
                }
            }
        }
        if !suffix.is_empty() {
            spans.push(Span::styled(suffix, Style::default().fg(theme.muted)));
        }
        out.push(WrappableLine::plain(truncate_spans_to_width(spans, width)));
        return;
    }

    let (status_glyph, status_color) = if live_status == Some("cancelled") {
        ("⊘", theme.warning)
    } else if is_error {
        ("✗", theme.error)
    } else {
        ("✓", theme.success)
    };
    let line_count = trimmed_line_count(output);
    let elapsed_label = match (started_at_ms, completed_at_ms) {
        (Some(start), Some(end)) => Some(crate::render::format_elapsed_ms(start, end)),
        _ => None,
    };

    if collapsed {
        let suffix = if line_count > 0 {
            match elapsed_label {
                Some(ref elapsed) => format!(
                    " · {} · {}  [Ctrl+O]",
                    format_line_count_label(line_count),
                    elapsed
                ),
                None => format!(" · {}  [Ctrl+O]", format_line_count_label(line_count)),
            }
        } else if let Some(ref elapsed) = elapsed_label {
            format!(" · {elapsed}")
        } else {
            String::new()
        };

        let mut spans = vec![
            Span::styled("▶ ", Style::default().fg(theme.muted)),
            Span::styled(status_glyph, Style::default().fg(status_color)),
            Span::raw(" "),
            Span::styled(
                tool_name.to_string(),
                crate::render::theme_text_style(theme).add_modifier(Modifier::BOLD),
            ),
        ];
        if let Some(sum) = summary {
            if width == 0 {
                spans.push(Span::styled(
                    format!(" ({sum})"),
                    Style::default().fg(theme.muted),
                ));
            } else {
                let fixed_w = 2
                    + display_width(status_glyph)
                    + 1
                    + display_width(tool_name)
                    + display_width(&suffix);
                let budget = width.saturating_sub(fixed_w + 3);
                if budget >= 3 {
                    let clipped = truncate_to_display_width(sum, budget);
                    spans.push(Span::styled(
                        format!(" ({clipped})"),
                        Style::default().fg(theme.muted),
                    ));
                }
            }
        }
        if !suffix.is_empty() {
            spans.push(Span::styled(suffix, Style::default().fg(theme.muted)));
        }
        out.push(WrappableLine::plain(truncate_spans_to_width(spans, width)));
        return;
    }

    let mut header_spans = vec![
        Span::styled("▼ ", Style::default().fg(theme.muted)),
        Span::styled(status_glyph, Style::default().fg(status_color)),
        Span::raw(" "),
        Span::styled(
            tool_name.to_string(),
            crate::render::theme_text_style(theme).add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(sum) = summary {
        header_spans.push(Span::styled(
            format!(" ({sum})"),
            Style::default().fg(theme.muted),
        ));
    }
    if let Some(ref elapsed) = elapsed_label {
        header_spans.push(Span::styled(
            format!(" · {elapsed}"),
            Style::default().fg(theme.muted),
        ));
    }
    out.push(WrappableLine::plain(Line::from(header_spans)));

    let clean_output = trim_trailing_newlines(output);
    if clean_output.is_empty() {
        return;
    }

    let gutter_style = Style::default().fg(theme.muted);
    let mut push_gutter_line = |line: Line<'static>| {
        let mut w = WrappableLine::plain(line);
        w.gutter_prefix_cols = 2;
        out.push(w);
    };
    if looks_like_unified_diff(clean_output) {
        for body_line in clean_output.lines() {
            push_gutter_line(Line::from(vec![
                Span::styled("│ ", gutter_style),
                style_diff_line(body_line, theme),
            ]));
        }
    } else {
        for ansi_line in crate::markdown::render_ansi_text_with_theme(clean_output, theme) {
            let mut spans = Vec::with_capacity(ansi_line.spans.len() + 1);
            spans.push(Span::styled("│ ", gutter_style));
            spans.extend(ansi_line.spans);
            push_gutter_line(Line::from(spans));
        }
    }
}

fn looks_like_unified_diff(output: &str) -> bool {
    let mut has_minus_hdr = false;
    let mut has_plus_hdr = false;
    for line in output.lines() {
        if line.starts_with("diff --git ") {
            return true;
        }
        if line.starts_with("@@ ") && line[3..].contains("@@") {
            return true;
        }
        if line.starts_with("--- ") {
            has_minus_hdr = true;
        } else if line.starts_with("+++ ") {
            has_plus_hdr = true;
        }
        if has_minus_hdr && has_plus_hdr {
            return true;
        }
    }
    false
}

fn style_diff_line(line: &str, theme: &ThemePalette) -> Span<'static> {
    if line.starts_with("@@") {
        Span::styled(line.to_string(), Style::default().fg(theme.diff_hunk))
    } else if line.starts_with("diff --git ")
        || line.starts_with("index ")
        || line.starts_with("--- ")
        || line.starts_with("+++ ")
    {
        Span::styled(
            line.to_string(),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )
    } else if line.starts_with('+') {
        Span::styled(line.to_string(), Style::default().fg(theme.diff_add))
    } else if line.starts_with('-') {
        Span::styled(line.to_string(), Style::default().fg(theme.diff_del))
    } else {
        Span::styled(line.to_string(), crate::render::theme_text_style(theme))
    }
}

pub(super) fn render_shell_execution(
    command: &str,
    stdout: &str,
    stderr: &str,
    exit_code: Option<i32>,
    collapsed: bool,
    theme: &ThemePalette,
    out: &mut Vec<Line<'static>>,
) {
    let Some(code) = exit_code else {
        out.push(Line::from(Span::styled(
            format!("$ {command}"),
            crate::render::theme_text_style(theme).add_modifier(Modifier::BOLD),
        )));
        return;
    };

    let exit_color = if code == 0 {
        theme.success
    } else {
        theme.error
    };
    out.push(Line::from(vec![
        Span::styled(
            format!("$ {command} "),
            crate::render::theme_text_style(theme).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("(exit {code})"), Style::default().fg(exit_color)),
    ]));

    let total_lines = shell_output_line_count(stdout, stderr);
    if total_lines == 0 {
        return;
    }

    if collapsed {
        out.push(Line::from(vec![
            Span::styled("▶ ", Style::default().fg(theme.muted)),
            Span::styled(
                format!("{}  [Ctrl+O]", format_line_count_label(total_lines)),
                Style::default().fg(theme.muted),
            ),
        ]));
        return;
    }

    let clean_stdout = trim_trailing_newlines(stdout);
    let clean_stderr = trim_trailing_newlines(stderr);
    let mut combined = String::new();
    if !clean_stdout.is_empty() {
        combined.push_str(clean_stdout);
    }
    if !clean_stderr.is_empty() {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str("[stderr]\n");
        combined.push_str(clean_stderr);
    }

    out.extend(crate::markdown::render_ansi_text_with_theme(
        &combined, theme,
    ));
}
