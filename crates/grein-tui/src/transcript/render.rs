use crate::markdown::WrappableLine;
use crate::theme::ThemePalette;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::render_tools::{render_shell_execution, render_tool_call};
use super::{TranscriptBlock, UserTurnStatus};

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

pub(super) fn display_width(text: &str) -> usize {
    crate::markdown::str_display_width(text)
}

pub(super) fn normalize_single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn truncate_to_display_width(text: &str, max_width: usize) -> String {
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

pub(super) fn format_line_count_label(count: usize) -> String {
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

fn shift_wrappable_cols(w: &mut WrappableLine, delta: usize) {
    if delta == 0 {
        return;
    }
    for r in &mut w.inline_code_ranges {
        r.col_start += delta;
        r.col_end += delta;
    }
    for r in &mut w.link_ranges {
        r.col_start += delta;
        r.col_end += delta;
    }
    if w.gutter_prefix_cols > 0 {
        w.gutter_prefix_cols += delta;
    }
    if let Some(ref mut cc) = w.code_copy {
        cc.start_col += delta;
        cc.end_col += delta;
    }
    if let Some(ref mut tr) = w.table_row {
        for cell in &mut tr.cells {
            cell.col_start += delta;
            cell.col_end += delta;
            if let Some((s, e)) = cell.content_cols {
                cell.content_cols = Some((s + delta, e + delta));
            }
        }
    }
}

fn wrappable_from_line_meta(
    line: Line<'static>,
    meta: crate::markdown::LineMeta,
) -> WrappableLine {
    let mut w = WrappableLine::plain(line);
    w.no_wrap = meta.is_fence_chrome || meta.table_row.is_some();
    w.table_row = meta.table_row.map(|b| *b);
    w.inline_code_ranges = meta.inline_code_ranges;
    w.link_ranges = meta.link_ranges;
    w.is_fence_chrome = meta.is_fence_chrome;
    w.gutter_prefix_cols = meta.gutter_prefix_cols;
    w.code_copy = meta.code_copy;
    w.soft_wrapped = meta.soft_wrapped;
    w.joined_by_space = meta.joined_by_space;
    w.hanging_indent_cols = meta.hanging_indent_cols;
    w
}

fn wrap_user_markdown_tagged(
    clean: &str,
    wrap_width: Option<usize>,
    theme: &ThemePalette,
) -> (Vec<Line<'static>>, Vec<crate::markdown::LineMeta>) {
    let md_tagged = crate::markdown::render_user_markdown_tagged_with_width_and_theme(
        clean,
        wrap_width,
        theme,
    );
    match wrap_width {
        Some(w) => crate::markdown::wrap_tagged_lines_with_meta(md_tagged, w),
        None => {
            let meta = md_tagged
                .iter()
                .map(|w| crate::markdown::LineMeta {
                    soft_wrapped: w.soft_wrapped,
                    joined_by_space: w.joined_by_space,
                    hanging_indent_cols: w.hanging_indent_cols,
                    table_row: w.table_row.clone().map(Box::new),
                    inline_code_ranges: w.inline_code_ranges.clone(),
                    link_ranges: w.link_ranges.clone(),
                    is_fence_chrome: w.is_fence_chrome,
                    gutter_prefix_cols: w.gutter_prefix_cols,
                    code_copy: w.code_copy.clone(),
                })
                .collect();
            let lines = md_tagged.into_iter().map(|w| w.line).collect();
            (lines, meta)
        }
    }
}

pub(super) fn render_block_with_theme_tagged(
    block: &TranscriptBlock,
    width: usize,
    theme: &ThemePalette,
    out: &mut Vec<WrappableLine>,
) {
    match block {
        TranscriptBlock::UserTurn {
            content, status, ..
        } => {
            let is_active = *status == UserTurnStatus::Active;
            let prompt_style = if is_active {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(theme.user_accent)
                    .add_modifier(Modifier::BOLD)
            };
            let cont_style = if is_active {
                Style::default().fg(theme.accent)
            } else {
                Style::default().fg(theme.user_text)
            };
            let active_pill = || {
                Span::styled(
                    "● working",
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                )
            };
            let clean = trim_trailing_newlines(content);
            if clean.is_empty() {
                if is_active {
                    out.push(WrappableLine::plain(Line::from(vec![
                        Span::styled("❯ ", prompt_style),
                        active_pill(),
                    ])));
                } else {
                    out.push(WrappableLine::plain(Line::from(Span::styled("❯ ", prompt_style))));
                }
                return;
            }
            if starts_with_code_fence(clean) {
                let (body_lines, body_meta) =
                    wrap_user_markdown_tagged(clean, (width > 0).then_some(width), theme);
                if is_active {
                    out.push(WrappableLine::plain(Line::from(vec![
                        Span::styled("❯ ", prompt_style),
                        active_pill(),
                    ])));
                } else {
                    out.push(WrappableLine::plain(Line::from(Span::styled("❯", prompt_style))));
                }
                for (line, meta) in body_lines.into_iter().zip(body_meta) {
                    out.push(wrappable_from_line_meta(line, meta));
                }
                return;
            }
            let inner_width = (width > 0).then(|| width.saturating_sub(2).max(1));
            let (wrapped, wrapped_meta) = wrap_user_markdown_tagged(clean, inner_width, theme);
            if wrapped.is_empty() {
                if is_active {
                    out.push(WrappableLine::plain(Line::from(vec![
                        Span::styled("❯ ", prompt_style),
                        active_pill(),
                    ])));
                } else {
                    out.push(WrappableLine::plain(Line::from(Span::styled("❯ ", prompt_style))));
                }
                return;
            }
            let mut appended_pill_inline = false;
            let total_lines = wrapped.len();
            for (idx, (line, meta)) in wrapped.into_iter().zip(wrapped_meta).enumerate() {
                let mut spans = Vec::with_capacity(line.spans.len() + 2);
                if idx == 0 {
                    spans.push(Span::styled("❯ ", prompt_style));
                } else {
                    spans.push(Span::styled("  ", cont_style));
                }
                spans.extend(line.spans);
                if is_active && idx == total_lines - 1 {
                    let line_w: usize = spans.iter().map(|s| display_width(s.content.as_ref())).sum();
                    let pill = active_pill();
                    let pill_w = display_width(pill.content.as_ref()) + 1;
                    if width == 0 || line_w + pill_w <= width {
                        spans.push(Span::raw(" "));
                        spans.push(pill);
                        appended_pill_inline = true;
                    }
                }
                let mut w = wrappable_from_line_meta(Line::from(spans), meta);
                shift_wrappable_cols(&mut w, 2);
                w.soft_wrapped = idx > 0 && w.soft_wrapped;
                w.hanging_indent_cols = if w.soft_wrapped {
                    2 + w.hanging_indent_cols
                } else {
                    0
                };
                out.push(w);
            }
            if is_active && !appended_pill_inline {
                out.push(WrappableLine::plain(Line::from(vec![
                    Span::raw("  "),
                    active_pill(),
                ])));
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
                    shift_wrappable_cols(&mut first, 2);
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
                out,
            );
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
        TranscriptBlock::TurnCancelled { reason, elapsed_ms } => {
            super::cards::render_turn_cancelled(reason.as_deref(), *elapsed_ms, width, theme, out);
        }
        TranscriptBlock::ErrorNotice { message } => {
            let style = Style::default()
                .fg(theme.error)
                .add_modifier(Modifier::BOLD);
            for (idx, line) in trim_trailing_newlines(message).split('\n').enumerate() {
                let prefix = if idx == 0 { "✗ Error: " } else { "         " };
                out.push(WrappableLine::plain(Line::from(Span::styled(
                    format!("{prefix}{}", line.trim_end_matches('\r')),
                    style,
                ))));
            }
        }
    }
}

pub(super) struct ToolCallView<'a> {
    pub(super) tool_name: &'a str,
    pub(super) summary: Option<&'a str>,
    pub(super) output: &'a str,
    pub(super) completed: bool,
    pub(super) is_error: bool,
    pub(super) collapsed: bool,
    pub(super) started_at_ms: Option<u64>,
    pub(super) completed_at_ms: Option<u64>,
    pub(super) live_status: Option<&'a str>,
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
