use crate::markdown::WrappableLine;
use crate::theme::ThemePalette;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::render::{trim_trailing_newlines, truncate_spans_to_width};

pub(crate) fn format_receipt_duration(elapsed_ms: u64) -> String {
    if elapsed_ms < 60_000 {
        format!("{:.1}s", elapsed_ms as f64 / 1000.0)
    } else {
        let secs = elapsed_ms / 1000;
        let hours = secs / 3600;
        let mins = (secs % 3600) / 60;
        let rem_secs = secs % 60;
        if hours > 0 {
            format!("{hours}h {mins:02}m {rem_secs:02}s")
        } else {
            format!("{mins}m {rem_secs:02}s")
        }
    }
}

pub(crate) fn format_receipt_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        format!("{tokens}")
    } else if tokens < 1_000_000 {
        let k = tokens / 1_000;
        let rem = (tokens % 1_000) / 100;
        if rem > 0 {
            format!("{k}.{rem}k")
        } else {
            format!("{k}k")
        }
    } else {
        let m = tokens / 1_000_000;
        let rem = (tokens % 1_000_000) / 100_000;
        if rem > 0 {
            format!("{m}.{rem}M")
        } else {
            format!("{m}M")
        }
    }
}

pub(crate) fn format_turn_receipt_text(
    elapsed_ms: u64,
    tool_count: usize,
    ctx_delta_tokens: Option<u64>,
    billed_tokens: Option<u64>,
) -> String {
    let mut out = format!("✓ {}", format_receipt_duration(elapsed_ms));
    if tool_count > 0 {
        let noun = if tool_count == 1 { "tool" } else { "tools" };
        out.push_str(&format!(" · {tool_count} {noun}"));
    }
    if let Some(delta) = ctx_delta_tokens.filter(|&d| d > 0) {
        out.push_str(&format!(" · +{} ctx", format_receipt_tokens(delta)));
    }
    if let Some(billed) = billed_tokens.filter(|&b| b > 0) {
        out.push_str(&format!(" · {} billed", format_receipt_tokens(billed)));
    }
    out
}

pub(crate) fn format_turn_cancelled_text(reason: Option<&str>, elapsed_ms: u64) -> String {
    let duration = format_receipt_duration(elapsed_ms);
    let clean_reason = reason
        .map(str::trim)
        .filter(|r| !r.is_empty() && !r.eq_ignore_ascii_case("cancelled"));
    match clean_reason {
        Some(r) => format!("  ⊘ Cancelled ({r}) · {duration}"),
        None => format!("  ⊘ Cancelled · {duration}"),
    }
}

pub(crate) fn format_join_landmark_plain(
    source: &str,
    diff_stats: Option<(usize, usize)>,
    summary: &str,
) -> String {
    let clean_source = source.trim();
    let display_source = if clean_source.is_empty() {
        "branch"
    } else {
        clean_source
    };
    let mut header = format!("━━ ᛇ Joined {display_source}");
    if let Some((add, del)) = diff_stats.filter(|&(a, d)| a > 0 || d > 0) {
        header.push_str(&format!(" · +{add}/-{del}"));
    }
    header.push_str(" ━━");
    let clean_summary = trim_trailing_newlines(summary);
    if clean_summary.trim().is_empty() {
        header
    } else {
        let indented = clean_summary
            .split('\n')
            .map(|l| format!("  {}", l.trim_end_matches('\r')))
            .collect::<Vec<_>>()
            .join("\n");
        format!("{header}\n{indented}")
    }
}

pub(super) fn render_join_landmark(
    source: &str,
    diff_stats: Option<(usize, usize)>,
    summary: &str,
    width: usize,
    theme: &ThemePalette,
    out: &mut Vec<WrappableLine>,
) {
    let border_style = Style::default()
        .fg(theme.success)
        .add_modifier(Modifier::BOLD);
    let accent_style = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let muted_style = Style::default().fg(theme.muted);

    let clean_source = source.trim();
    let display_source = if clean_source.is_empty() {
        "branch"
    } else {
        clean_source
    };

    let mut header_spans = vec![
        Span::styled("━━ ", border_style),
        Span::styled("ᛇ ", accent_style),
        Span::styled(format!("Joined {display_source}"), border_style),
    ];
    if let Some((add, del)) = diff_stats.filter(|&(a, d)| a > 0 || d > 0) {
        header_spans.push(Span::styled(" · ", muted_style));
        header_spans.push(Span::styled(
            format!("+{add}"),
            Style::default()
                .fg(theme.diff_add)
                .add_modifier(Modifier::BOLD),
        ));
        header_spans.push(Span::styled("/", muted_style));
        header_spans.push(Span::styled(
            format!("-{del}"),
            Style::default()
                .fg(theme.diff_del)
                .add_modifier(Modifier::BOLD),
        ));
    }
    header_spans.push(Span::styled(" ━━", border_style));

    out.push(WrappableLine::plain(truncate_spans_to_width(
        header_spans,
        width,
    )));

    let clean_summary = trim_trailing_newlines(summary);
    if clean_summary.trim().is_empty() {
        return;
    }

    let text_style = crate::render::theme_text_style(theme);
    let raw_lines: Vec<Line<'static>> = clean_summary
        .split('\n')
        .map(|l| {
            Line::from(Span::styled(
                l.trim_end_matches('\r').to_string(),
                text_style,
            ))
        })
        .collect();
    let wrapped = if width > 0 {
        let inner_width = width.saturating_sub(2).max(1);
        crate::markdown::wrap_styled_lines_plain_with_meta(raw_lines, inner_width).0
    } else {
        raw_lines
    };
    for line in wrapped {
        let mut spans = Vec::with_capacity(line.spans.len() + 1);
        spans.push(Span::styled("  ", muted_style));
        spans.extend(line.spans);
        out.push(WrappableLine::plain(Line::from(spans)));
    }
}

pub(super) fn render_turn_receipt(
    elapsed_ms: u64,
    tool_count: usize,
    ctx_delta_tokens: Option<u64>,
    billed_tokens: Option<u64>,
    width: usize,
    theme: &ThemePalette,
    out: &mut Vec<WrappableLine>,
) {
    let text = format_turn_receipt_text(elapsed_ms, tool_count, ctx_delta_tokens, billed_tokens);
    let line = truncate_spans_to_width(
        vec![Span::styled(text, Style::default().fg(theme.muted))],
        width,
    );
    out.push(WrappableLine::plain(line));
}

pub(super) fn render_turn_cancelled(
    reason: Option<&str>,
    elapsed_ms: u64,
    width: usize,
    theme: &ThemePalette,
    out: &mut Vec<WrappableLine>,
) {
    let duration = format_receipt_duration(elapsed_ms);
    let clean_reason = reason
        .map(str::trim)
        .filter(|r| !r.is_empty() && !r.eq_ignore_ascii_case("cancelled"));
    let mut spans = vec![Span::styled(
        "  ⊘ Cancelled",
        Style::default().fg(theme.warning),
    )];
    if let Some(r) = clean_reason {
        spans.push(Span::styled(
            format!(" ({r})"),
            Style::default().fg(theme.muted),
        ));
    }
    spans.push(Span::styled(
        format!(" · {duration}"),
        Style::default().fg(theme.muted),
    ));
    out.push(WrappableLine::plain(truncate_spans_to_width(spans, width)));
}

#[cfg(test)]
mod tests {
    use super::format_receipt_duration;

    #[test]
    fn format_receipt_duration_rolls_over_to_hours() {
        assert_eq!(format_receipt_duration(0), "0.0s");
        assert_eq!(format_receipt_duration(12_300), "12.3s");
        assert_eq!(format_receipt_duration(60_000), "1m 00s");
        assert_eq!(format_receipt_duration(3_599_000), "59m 59s");
        assert_eq!(format_receipt_duration(3_600_000), "1h 00m 00s");
        assert_eq!(
            format_receipt_duration((218 * 60 + 29) * 1000),
            "3h 38m 29s"
        );
    }
}
