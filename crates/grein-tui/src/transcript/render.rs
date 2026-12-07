use crate::markdown::WrappableLine;
use crate::theme::ThemePalette;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::TranscriptBlock;

pub(super) fn trim_trailing_newlines(text: &str) -> &str {
    text.trim_end_matches(['\r', '\n'])
}

pub(super) fn starts_with_code_fence(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("```") || trimmed.starts_with("~~~")
}

pub(super) fn trimmed_line_count(text: &str) -> usize {
    let clean = trim_trailing_newlines(text);
    if clean.is_empty() {
        0
    } else {
        clean.lines().count()
    }
}

pub(super) fn shell_output_line_count(stdout: &str, stderr: &str) -> usize {
    trimmed_line_count(stdout) + trimmed_line_count(stderr)
}

pub(super) fn clean_summary(summary: Option<&str>) -> Option<&str> {
    summary.map(str::trim).filter(|s| !s.is_empty())
}

pub(crate) fn format_compact_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        format!("{tokens}")
    } else if tokens < 1_000_000 {
        let k = tokens / 1_000;
        let rem = (tokens % 1_000) / 100;
        if tokens < 10_000 && rem > 0 {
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

fn display_width(text: &str) -> usize {
    text.chars().map(crate::markdown::char_display_width).sum()
}

fn normalize_single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_to_display_width(text: &str, max_width: usize) -> String {
    let clean = normalize_single_line(text);
    if max_width == 0 {
        return String::new();
    }
    if display_width(&clean) <= max_width {
        return clean;
    }
    if max_width == 1 {
        return "…".to_string();
    }
    let target = max_width - 1;
    let mut out = String::new();
    let mut cur = 0usize;
    for ch in clean.chars() {
        let cw = crate::markdown::char_display_width(ch);
        if cur + cw > target {
            break;
        }
        out.push(ch);
        cur += cw;
    }
    out.push('…');
    out
}

pub(super) fn truncate_spans_to_width(spans: Vec<Span<'static>>, max_width: usize) -> Line<'static> {
    if max_width == 0 {
        return Line::from(spans);
    }
    let total: usize = spans.iter().map(|s| display_width(s.content.as_ref())).sum();
    if total <= max_width {
        return Line::from(spans);
    }
    if max_width == 1 {
        let style = spans.first().map_or_else(Style::default, |s| s.style);
        return Line::from(Span::styled("…", style));
    }
    let target = max_width - 1;
    let mut out = Vec::new();
    let mut cur = 0usize;
    let mut last_style = Style::default();
    for sp in spans {
        last_style = sp.style;
        let mut buf = String::new();
        for ch in sp.content.chars() {
            let cw = crate::markdown::char_display_width(ch);
            if cur + cw > target {
                if !buf.is_empty() {
                    out.push(Span::styled(buf, sp.style));
                }
                out.push(Span::styled("…", last_style));
                return Line::from(out);
            }
            buf.push(ch);
            cur += cw;
        }
        if !buf.is_empty() {
            out.push(Span::styled(buf, sp.style));
        }
    }
    out.push(Span::styled("…", last_style));
    Line::from(out)
}

fn format_line_count_label(count: usize) -> String {
    if count == 1 {
        "1 line".to_string()
    } else {
        format!("{count} lines")
    }
}

fn starts_with_table_or_hr(content: &str, body: &[WrappableLine]) -> bool {
    if let Some(first_raw) = content.lines().map(str::trim).find(|l| !l.is_empty()) {
        if first_raw.starts_with('|') || crate::markdown::is_horizontal_rule(first_raw) {
            return true;
        }
    }
    body.iter()
        .map(|w| {
            w.line
                .spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .find(|s| !s.trim().is_empty())
        .is_some_and(|rendered| {
            let trimmed = rendered.trim_start();
            trimmed.starts_with('┌')
                || trimmed.starts_with('╭')
                || trimmed.starts_with("───")
        })
}

fn starts_with_standalone_block(content: &str, body: &[WrappableLine]) -> bool {
    starts_with_code_fence(content) || starts_with_table_or_hr(content, body)
}

fn is_blank_wrappable_line(w: &WrappableLine) -> bool {
    w.line.spans.iter().all(|s| s.content.trim().is_empty())
}

fn push_plain_lines(out: &mut Vec<WrappableLine>, lines: Vec<Line<'static>>) {
    out.extend(lines.into_iter().map(WrappableLine::plain));
}

pub(super) fn render_block_with_theme_tagged(
    block: &TranscriptBlock,
    width: usize,
    theme: &ThemePalette,
    out: &mut Vec<WrappableLine>,
) {
    match block {
        TranscriptBlock::UserTurn { content } => {
            let mut plain_out = Vec::new();
            let prompt_style = Style::default()
                .fg(theme.user_accent)
                .add_modifier(Modifier::BOLD);
            let cont_style = Style::default().fg(theme.user_text);
            let clean = trim_trailing_newlines(content);
            if clean.is_empty() {
                plain_out.push(Line::from(Span::styled("❯ ", prompt_style)));
                push_plain_lines(out, plain_out);
                return;
            }
            if starts_with_code_fence(clean) {
                let md_lines = crate::markdown::render_user_markdown_lines_with_width_and_theme(
                    clean,
                    (width > 0).then_some(width),
                    theme,
                );
                let body = if width > 0 {
                    crate::markdown::wrap_styled_lines(md_lines, width)
                } else {
                    md_lines
                };
                plain_out.push(Line::from(Span::styled("❯", prompt_style)));
                plain_out.extend(body);
                push_plain_lines(out, plain_out);
                return;
            }
            let inner_width = (width > 0).then(|| width.saturating_sub(2).max(1));
            let md_tagged = crate::markdown::render_user_markdown_tagged_with_width_and_theme(
                clean,
                inner_width,
                theme,
            );
            let (wrapped, wrapped_meta) = match inner_width {
                Some(w) => crate::markdown::wrap_tagged_lines_with_meta(md_tagged, w),
                None => {
                    let meta = md_tagged
                        .iter()
                        .map(|w| crate::markdown::LineMeta {
                            inline_code_ranges: w.inline_code_ranges.clone(),
                            ..Default::default()
                        })
                        .collect();
                    let lines = md_tagged.into_iter().map(|w| w.line).collect();
                    (lines, meta)
                }
            };
            if wrapped.is_empty() {
                out.push(WrappableLine::plain(Line::from(Span::styled("❯ ", prompt_style))));
                return;
            }
            for (idx, (line, meta)) in wrapped.into_iter().zip(wrapped_meta).enumerate() {
                let mut spans = Vec::with_capacity(line.spans.len() + 1);
                if idx == 0 {
                    spans.push(Span::styled("❯ ", prompt_style));
                } else {
                    spans.push(Span::styled("  ", cont_style));
                }
                spans.extend(line.spans);
                let mut w = WrappableLine::plain(Line::from(spans));
                w.inline_code_ranges = meta
                    .inline_code_ranges
                    .into_iter()
                    .map(|mut r| {
                        r.col_start += 2;
                        r.col_end += 2;
                        r
                    })
                    .collect();
                w.soft_wrapped = idx > 0 && meta.soft_wrapped;
                w.joined_by_space = meta.joined_by_space;
                w.hanging_indent_cols = if idx > 0 && meta.soft_wrapped { 2 } else { 0 };
                out.push(w);
            }
        }
        TranscriptBlock::AssistantMarkdown { content } => {
            let accent_style = Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD);
            let body: Vec<WrappableLine> =
                crate::markdown::render_markdown_tagged_with_width_and_theme(
                    content, width, theme,
                )
                .into_iter()
                .skip_while(is_blank_wrappable_line)
                .collect();
            if content.trim().is_empty() || body.is_empty() {
                out.push(WrappableLine::plain(Line::from(Span::styled("✦", accent_style))));
                return;
            }
            if starts_with_standalone_block(content, &body) {
                out.push(WrappableLine::plain(Line::from(Span::styled("✦", accent_style))));
                out.extend(body);
            } else {
                let mut iter = body.into_iter();
                if let Some(mut first) = iter.next() {
                    let mut spans = Vec::with_capacity(first.line.spans.len() + 1);
                    spans.push(Span::styled("✦ ", accent_style));
                    spans.extend(first.line.spans);
                    first.line.spans = spans;
                    for r in &mut first.inline_code_ranges {
                        r.col_start += 2;
                        r.col_end += 2;
                    }
                    out.push(first);
                }
                out.extend(iter);
            }
        }
        TranscriptBlock::ToolCall {
            tool_name,
            summary,
            output,
            completed,
            is_error,
            collapsed,
            started_at_ms,
            completed_at_ms,
            live_status,
            ..
        } => {
            let mut plain_out = Vec::new();
            render_tool_call(
                ToolCallView {
                    tool_name,
                    summary: summary.as_deref(),
                    output,
                    completed: *completed,
                    is_error: *is_error,
                    collapsed: *collapsed,
                    started_at_ms: *started_at_ms,
                    completed_at_ms: *completed_at_ms,
                    live_status: live_status.as_deref(),
                },
                width,
                theme,
                &mut plain_out,
            );
            push_plain_lines(out, plain_out);
        }
        TranscriptBlock::ShellExecution {
            command,
            stdout,
            stderr,
            exit_code,
            collapsed,
        } => {
            let mut plain_out = Vec::new();
            render_shell_execution(
                command,
                stdout,
                stderr,
                *exit_code,
                *collapsed,
                theme,
                &mut plain_out,
            );
            push_plain_lines(out, plain_out);
        }
        TranscriptBlock::JoinNote { text } => {
            let style = Style::default()
                .fg(theme.muted)
                .add_modifier(Modifier::ITALIC);
            for (idx, line) in trim_trailing_newlines(text).split('\n').enumerate() {
                let prefix = if idx == 0 { "↳ " } else { "  " };
                out.push(WrappableLine::plain(Line::from(Span::styled(
                    format!("{prefix}{}", line.trim_end_matches('\r')),
                    style,
                ))));
            }
        }
        TranscriptBlock::JoinLandmark {
            source,
            diff_stats,
            summary,
        } => {
            super::cards::render_join_landmark(source, *diff_stats, summary, width, theme, out);
        }
        TranscriptBlock::TurnReceipt {
            elapsed_ms,
            tool_count,
            ctx_delta_tokens,
            billed_tokens,
        } => {
            super::cards::render_turn_receipt(
                *elapsed_ms,
                *tool_count,
                *ctx_delta_tokens,
                *billed_tokens,
                width,
                theme,
                out,
            );
        }
        TranscriptBlock::ErrorNotice { message } => {
            let style = Style::default()
                .fg(theme.error)
                .add_modifier(Modifier::BOLD);
            for (idx, line) in trim_trailing_newlines(message).split('\n').enumerate() {
                let prefix = if idx == 0 { "✖ Error: " } else { "         " };
                out.push(WrappableLine::plain(Line::from(Span::styled(
                    format!("{prefix}{}", line.trim_end_matches('\r')),
                    style,
                ))));
            }
        }
    }
}

struct ToolCallView<'a> {
    tool_name: &'a str,
    summary: Option<&'a str>,
    output: &'a str,
    completed: bool,
    is_error: bool,
    collapsed: bool,
    started_at_ms: Option<u64>,
    completed_at_ms: Option<u64>,
    live_status: Option<&'a str>,
}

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
        ("✖", theme.error)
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
            Style::default().add_modifier(Modifier::BOLD),
        ),
    ];

    if !details.is_empty() {
        let fixed_w = 2 + display_width(status_glyph) + 1 + display_width(&count_label) + display_width(&suffix);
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

fn render_tool_call(
    view: ToolCallView<'_>,
    width: usize,
    theme: &ThemePalette,
    out: &mut Vec<Line<'static>>,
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
            let elapsed = crate::render::format_elapsed_ms(start, crate::runner::now_epoch_ms());
            suffix.push_str(&format!(" · {elapsed}"));
        }
        let head = format!("⚙ {tool_name}");
        let mut spans = vec![Span::styled(head.clone(), Style::default().fg(theme.warning))];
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
        out.push(truncate_spans_to_width(spans, width));
        return;
    }

    let (status_glyph, status_color) = if is_error {
        ("✖", theme.error)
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
                Style::default().add_modifier(Modifier::BOLD),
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
        out.push(truncate_spans_to_width(spans, width));
        return;
    }

    let mut header_spans = vec![
        Span::styled("▼ ", Style::default().fg(theme.muted)),
        Span::styled(status_glyph, Style::default().fg(status_color)),
        Span::raw(" "),
        Span::styled(
            tool_name.to_string(),
            Style::default().add_modifier(Modifier::BOLD),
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
    out.push(Line::from(header_spans));

    let clean_output = trim_trailing_newlines(output);
    if clean_output.is_empty() {
        return;
    }

    let gutter_style = Style::default().fg(theme.muted);
    if looks_like_unified_diff(clean_output) {
        for body_line in clean_output.lines() {
            out.push(Line::from(vec![
                Span::styled("│ ", gutter_style),
                style_diff_line(body_line, theme),
            ]));
        }
    } else {
        for ansi_line in crate::markdown::render_ansi_text(clean_output) {
            let mut spans = Vec::with_capacity(ansi_line.spans.len() + 1);
            spans.push(Span::styled("│ ", gutter_style));
            spans.extend(ansi_line.spans);
            out.push(Line::from(spans));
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
        Span::raw(line.to_string())
    }
}

fn render_shell_execution(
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
            Style::default().add_modifier(Modifier::BOLD),
        )));
        return;
    };

    let exit_color = if code == 0 { theme.success } else { theme.error };
    out.push(Line::from(vec![
        Span::styled(
            format!("$ {command} "),
            Style::default().add_modifier(Modifier::BOLD),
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

    out.extend(crate::markdown::render_ansi_text(&combined));
}

fn parse_fence_open(line: &str) -> Option<(char, usize)> {
    let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 3 {
        return None;
    }
    let rest = &line[leading_spaces..];
    let fence_ch = rest.chars().next()?;
    if fence_ch != '`' && fence_ch != '~' {
        return None;
    }
    let count = rest.bytes().take_while(|&b| b == fence_ch as u8).count();
    if count < 3 {
        return None;
    }
    let info = &rest[count..];
    if fence_ch == '`' && info.contains('`') {
        return None;
    }
    Some((fence_ch, count))
}

fn is_fence_close(line: &str, fence_ch: char, min_len: usize) -> bool {
    let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 3 {
        return false;
    }
    let rest = &line[leading_spaces..];
    let count = rest.bytes().take_while(|&b| b == fence_ch as u8).count();
    count >= min_len && rest[count..].trim().is_empty()
}

pub(crate) fn extract_last_fenced_code_block(markdown: &str, last_code: &mut Option<String>) {
    let mut active_fence: Option<(char, usize, Vec<&str>)> = None;
    for line in markdown.lines() {
        match &mut active_fence {
            Some((fence_ch, fence_len, body_lines)) => {
                if is_fence_close(line, *fence_ch, *fence_len) {
                    *last_code = Some(body_lines.join("\n"));
                    active_fence = None;
                } else {
                    body_lines.push(line);
                }
            }
            None => {
                if let Some((fence_ch, fence_len)) = parse_fence_open(line) {
                    active_fence = Some((fence_ch, fence_len, Vec::new()));
                }
            }
        }
    }
}

pub(super) fn strip_ansi_sequences(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut plain_start = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        match bytes[i] {
            0x1B => {
                out.push_str(&input[plain_start..i]);
                i = skip_escape_sequence(bytes, i);
                plain_start = i;
            }
            b'\r' => {
                out.push_str(&input[plain_start..i]);
                i += 1;
                plain_start = i;
            }
            _ => i += 1,
        }
    }
    out.push_str(&input[plain_start..]);
    out
}

fn skip_escape_sequence(bytes: &[u8], esc_idx: usize) -> usize {
    let Some(&next) = bytes.get(esc_idx + 1) else {
        return bytes.len();
    };
    match next {
        b'[' => {
            let mut j = esc_idx + 2;
            while j < bytes.len() && (0x20..=0x3F).contains(&bytes[j]) {
                j += 1;
            }
            if j >= bytes.len() {
                bytes.len()
            } else if (0x40..=0x7E).contains(&bytes[j]) {
                j + 1
            } else {
                j
            }
        }
        b']' => {
            let mut j = esc_idx + 2;
            while j < bytes.len() {
                if bytes[j] == 0x07 {
                    return j + 1;
                }
                if bytes[j] == 0x1B && bytes.get(j + 1) == Some(&b'\\') {
                    return j + 2;
                }
                j += 1;
            }
            bytes.len()
        }
        b'(' | b')' | b'*' | b'+' => {
            if esc_idx + 2 < bytes.len() && bytes[esc_idx + 2].is_ascii() {
                esc_idx + 3
            } else if esc_idx + 2 < bytes.len() {
                esc_idx + 2
            } else {
                bytes.len()
            }
        }
        b if (0x20..=0x7E).contains(&b) => esc_idx + 2,
        _ => esc_idx + 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::{wrap_tagged_lines_with_meta, LineMeta};
    use crate::selection::extract_lines_selection;
    use crate::transcript::ThreadTranscript;

    fn plain(lines: &[Line<'_>]) -> Vec<String> {
        lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn test_assistant_markdown_first_line_bullet_preserves_meta_and_adaptive_spacing() {
        let mut tr = ThreadTranscript::new();
        tr.append_assistant_chunk("- alpha beta gamma delta\n- second item");
        let palette = ThemePalette::default();
        let raw_lines = tr.render_tagged_lines_with_options(18, &palette, true);
        let (wrapped, meta) = wrap_tagged_lines_with_meta(raw_lines, 18);

        assert_eq!(
            plain(&wrapped),
            vec!["✦ • alpha beta", "    gamma delta", "• second item"]
        );
        assert_eq!(
            meta,
            vec![
                LineMeta {
                    soft_wrapped: false,
                    joined_by_space: false,
                    hanging_indent_cols: 0,
                    table_row: None,
                    inline_code_ranges: vec![],
                },
                LineMeta {
                    soft_wrapped: true,
                    joined_by_space: true,
                    hanging_indent_cols: 4,
                    table_row: None,
                    inline_code_ranges: vec![],
                },
                LineMeta {
                    soft_wrapped: false,
                    joined_by_space: false,
                    hanging_indent_cols: 0,
                    table_row: None,
                    inline_code_ranges: vec![],
                },
            ]
        );
        assert_eq!(
            extract_lines_selection(&wrapped, &meta, (0, 0), (1, 18)),
            "✦ • alpha beta gamma delta"
        );

        let mut tr3 = ThreadTranscript::new();
        tr3.append_assistant_chunk("- alpha beta gamma delta epsilon zeta\n- second item");
        let raw3 = tr3.render_tagged_lines_with_options(18, &palette, true);
        let (wrapped3, meta3) = wrap_tagged_lines_with_meta(raw3, 18);
        assert_eq!(
            plain(&wrapped3),
            vec![
                "✦ • alpha beta",
                "    gamma delta",
                "    epsilon zeta",
                "",
                "• second item",
            ]
        );
        assert_eq!(meta3[3], LineMeta::default());
    }
}
