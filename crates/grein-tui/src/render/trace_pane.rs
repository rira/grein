use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use grein_core::{
    summarize_subagent_children, ExecutionSpan, SpanKind, SpanPhase, WorkspaceSnapshot,
};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Borders, Paragraph};
use ratatui::Frame;

use crate::markdown::{
    str_display_width, wrap_tagged_lines_with_meta, LineMeta, LinkRange, WrappableLine,
};
use crate::theme::ThemePalette;

use super::chrome::{display_width, truncate_single_line};
use super::layout::{contrast_fg_for_bg, rounded_block_styled, theme_text_style, themed_border_style};
use super::trace_bars::{
    format_duration_ms, format_tokens_compact, render_waterfall_bar, truncate_detail_lines,
};

const MAX_DRILLDOWN_DETAIL_LINES: usize = 12;

pub struct TracePaneRenderInput<'a> {
    pub thread_title: &'a str,
    pub spans: &'a [ExecutionSpan],
    pub snapshots: &'a [WorkspaceSnapshot],
    pub expanded_turns: &'a HashSet<String>,
    pub expanded_subagents: &'a HashSet<String>,
    pub selected_row: usize,
    pub drilldown_open: bool,
    pub scroll_y: usize,
    pub auto_follow: bool,
    pub ensure_selected_visible: bool,
    pub thread_cwd: Option<String>,
    pub now_ms: u64,
    pub loading: bool,
    pub capture_lines: bool,
    pub is_focused: bool,
    pub borders: Borders,
    pub theme: &'a ThemePalette,
}

pub struct TracePaneRenderResult {
    pub scroll_y: usize,
    pub max_scroll: usize,
    pub inner_rect: Option<Rect>,
    pub lines: Arc<Vec<Line<'static>>>,
    pub meta: Arc<Vec<LineMeta>>,
}

pub(super) struct TurnGroup<'a> {
    trace_id: &'a str,
    turn_number: usize,
    turn_span: Option<&'a ExecutionSpan>,
    start_ms: u64,
    span_ms: u64,
    duration_ms: u64,
    pub(super) input_tokens: u64,
    pub(super) output_tokens: u64,
    subagent_count: usize,
    wait_count: usize,
    pub(super) direct_children: Vec<&'a ExecutionSpan>,
    children_by_parent: HashMap<&'a str, Vec<&'a ExecutionSpan>>,
}

struct SpanRowView<'a> {
    span: &'a ExecutionSpan,
    turn_start_ms: u64,
    turn_span_ms: u64,
    depth: usize,
    is_last: bool,
    parent_is_last: bool,
    subagent_children: &'a [&'a ExecutionSpan],
    subagent_expanded: bool,
}

enum TraceRowKind<'a> {
    Turn(&'a TurnGroup<'a>),
    Span(SpanRowView<'a>),
}

struct TraceRow<'a> {
    kind: TraceRowKind<'a>,
    target_span: Option<&'a ExecutionSpan>,
}

pub(super) fn empty_render_result() -> TracePaneRenderResult {
    TracePaneRenderResult {
        scroll_y: 0, max_scroll: 0, inner_rect: None,
        lines: Arc::new(Vec::new()), meta: Arc::new(Vec::new()),
    }
}

fn phase_color(phase: SpanPhase, theme: &ThemePalette) -> Color {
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

pub(super) fn group_turns<'a>(spans: &'a [ExecutionSpan], now_ms: u64) -> Vec<TurnGroup<'a>> {
    let mut by_trace: HashMap<&'a str, Vec<&'a ExecutionSpan>> = HashMap::new();
    for span in spans {
        by_trace.entry(span.trace_id.as_str()).or_default().push(span);
    }
    let mut groups: Vec<TurnGroup<'a>> = by_trace.into_iter().map(|(trace_id, mut trace_spans)| {
        trace_spans.sort_by(|a, b| a.started_at_ms.cmp(&b.started_at_ms).then_with(|| a.span_id.cmp(&b.span_id)));
        let turn_span = trace_spans.iter().copied().find(|s| s.kind == SpanKind::Turn);
        let start_ms = turn_span.map(|s| s.started_at_ms).or_else(|| trace_spans.iter().map(|s| s.started_at_ms).min()).unwrap_or(0);
        let max_end_ms = trace_spans.iter().map(|s| s.ended_at_ms.unwrap_or(now_ms)).max().unwrap_or(start_ms);
        let turn_end_ms = turn_span.map(|s| s.ended_at_ms.unwrap_or(now_ms)).unwrap_or(max_end_ms);
        let duration_ms = turn_span.map(|s| s.duration_ms(now_ms)).unwrap_or_else(|| max_end_ms.saturating_sub(start_ms));
        let span_ms = turn_end_ms.max(max_end_ms).saturating_sub(start_ms).max(1);
        let input_tokens = turn_span.and_then(|s| s.input_tokens).unwrap_or_else(|| {
            trace_spans
                .iter()
                .filter(|s| s.kind != SpanKind::Turn)
                .filter_map(|s| s.input_tokens)
                .fold(0u64, u64::saturating_add)
        });
        let output_tokens = turn_span.and_then(|s| s.output_tokens).unwrap_or_else(|| {
            trace_spans
                .iter()
                .filter(|s| s.kind != SpanKind::Turn)
                .filter_map(|s| s.output_tokens)
                .fold(0u64, u64::saturating_add)
        });
        let subagent_count = trace_spans.iter().filter(|s| s.kind == SpanKind::Subagent).count();
        let wait_count = trace_spans.iter().filter(|s| s.kind == SpanKind::WaitPermission).count();
        let subagent_ids: HashSet<&str> = trace_spans
            .iter()
            .filter(|s| s.kind == SpanKind::Subagent)
            .map(|s| s.span_id.as_str())
            .collect();
        let (mut children_by_parent, mut direct_children): (HashMap<&'a str, Vec<&'a ExecutionSpan>>, Vec<&'a ExecutionSpan>) = (HashMap::new(), Vec::new());
        for &span in &trace_spans {
            if span.kind == SpanKind::Turn { continue; }
            match span.parent_span_id.as_deref() {
                Some(pid) if pid != span.span_id && subagent_ids.contains(pid) => {
                    children_by_parent.entry(pid).or_default().push(span)
                }
                _ => direct_children.push(span),
            }
        }
        TurnGroup { trace_id, turn_number: 0, turn_span, start_ms, span_ms, duration_ms, input_tokens, output_tokens, subagent_count, wait_count, direct_children, children_by_parent }
    }).collect();
    groups.sort_by(|a, b| a.start_ms.cmp(&b.start_ms).then_with(|| a.trace_id.cmp(b.trace_id)));
    for (idx, group) in groups.iter_mut().enumerate() { group.turn_number = idx + 1; }
    groups.reverse();
    groups
}

fn flatten_visible_rows<'a>(turns: &'a [TurnGroup<'a>], expanded_turns: &HashSet<String>, expanded_subagents: &HashSet<String>) -> Vec<TraceRow<'a>> {
    let mut rows = Vec::new();
    for turn in turns {
        rows.push(TraceRow { kind: TraceRowKind::Turn(turn), target_span: turn.turn_span.or_else(|| turn.direct_children.first().copied()) });
        if !expanded_turns.contains(turn.trace_id) { continue; }
        let child_count = turn.direct_children.len();
        for (idx, &child) in turn.direct_children.iter().enumerate() {
            let is_last = idx + 1 == child_count;
            let sub_children = turn.children_by_parent.get(child.span_id.as_str()).map(Vec::as_slice).unwrap_or(&[]);
            let sub_expanded = child.kind == SpanKind::Subagent && expanded_subagents.contains(&child.span_id);
            rows.push(TraceRow {
                kind: TraceRowKind::Span(SpanRowView { span: child, turn_start_ms: turn.start_ms, turn_span_ms: turn.span_ms, depth: 0, is_last, parent_is_last: false, subagent_children: sub_children, subagent_expanded: sub_expanded }),
                target_span: Some(child),
            });
            if sub_expanded {
                for (n_idx, &nested) in sub_children.iter().enumerate() {
                    rows.push(TraceRow {
                        kind: TraceRowKind::Span(SpanRowView { span: nested, turn_start_ms: turn.start_ms, turn_span_ms: turn.span_ms, depth: 1, is_last: n_idx + 1 == sub_children.len(), parent_is_last: is_last, subagent_children: &[], subagent_expanded: false }),
                        target_span: Some(nested),
                    });
                }
            }
        }
    }
    rows
}

fn format_header_title(thread_title: &str, turn_count: usize, total_duration_ms: u64, max_width: usize, theme: &ThemePalette) -> (Line<'static>, Option<Line<'static>>) {
    let accent_bold = Style::default().fg(theme.accent).add_modifier(Modifier::BOLD);
    let bold_text = theme_text_style(theme).add_modifier(Modifier::BOLD);
    let muted = Style::default().fg(theme.muted);
    let clean_title = if thread_title.trim().is_empty() { "untitled" } else { thread_title.trim() };
    let stats = format!("{turn_count}t · {}", format_duration_ms(total_duration_ms));
    let full = Line::from(vec![
        Span::raw(" "), Span::styled("Stage · ", accent_bold), Span::styled("◈ ", accent_bold),
        Span::styled("Trace", bold_text), Span::styled(" · ", muted),
        Span::styled(clean_title.to_string(), bold_text), Span::styled(format!(" · {stats} · READ-ONLY "), muted),
    ]);
    if full.width() <= max_width { return (full, None); }
    let badge = Line::from(Span::styled(" READ-ONLY ", muted));
    let avail_for_title = max_width.saturating_sub(badge.width() + display_width(" Stage · ◈ Trace ·  · ") + display_width(&stats));
    if avail_for_title >= 6 {
        let left = Line::from(vec![
            Span::raw(" "), Span::styled("Stage · ", accent_bold), Span::styled("◈ ", accent_bold),
            Span::styled("Trace", bold_text), Span::styled(" · ", muted),
            Span::styled(truncate_single_line(clean_title, avail_for_title), bold_text), Span::styled(format!(" · {stats} "), muted),
        ]);
        return (left, Some(badge));
    }
    let compact = truncate_single_line(&format!("Stage · ◈ Trace · {clean_title} · {stats}"), max_width.saturating_sub(2));
    (Line::from(vec![Span::raw(" "), Span::styled(compact, bold_text), Span::raw(" ")]), None)
}

fn find_turn_snapshot<'a>(snapshots: &'a [WorkspaceSnapshot], trace_id: &str) -> Option<&'a WorkspaceSnapshot> {
    crate::app::snapshots::find_snapshot_for_turn_in(snapshots, trace_id)
}

fn find_span_snapshot<'a>(snapshots: &'a [WorkspaceSnapshot], span: &ExecutionSpan) -> Option<&'a WorkspaceSnapshot> {
    crate::app::snapshots::find_snapshot_for_span_in(snapshots, span)
}

fn render_turn_header_line(turn: &TurnGroup<'_>, expanded: bool, selected: bool, has_snapshot: bool, max_width: usize, theme: &ThemePalette) -> WrappableLine {
    let arrow = if expanded { "▾ " } else { "▸ " };
    let mut parts = vec![format!("Turn #{} · {}", turn.turn_number, format_duration_ms(turn.duration_ms))];
    if turn.input_tokens > 0 || turn.output_tokens > 0 {
        parts.push(format!("{} in / {} out", format_tokens_compact(turn.input_tokens), format_tokens_compact(turn.output_tokens)));
    }
    if turn.subagent_count > 0 { parts.push(format!("{} {}", turn.subagent_count, if turn.subagent_count == 1 { "subagent" } else { "subagents" })); }
    if turn.wait_count > 0 { parts.push(format!("{} {}", turn.wait_count, if turn.wait_count == 1 { "wait" } else { "waits" })); }
    let status_phase = turn.turn_span.map(|s| s.phase).unwrap_or(SpanPhase::Completed);
    let accent_style = Style::default().fg(phase_color(status_phase, theme)).add_modifier(Modifier::BOLD);
    let summary_text = truncate_single_line(&parts.join(" · "), max_width.saturating_sub(if has_snapshot { 8 } else { 4 }));
    let mut line = if selected {
        let sel = selection_row_style(theme);
        let mut spans = vec![Span::styled(" ", sel), Span::styled(arrow, sel.add_modifier(Modifier::BOLD)), Span::styled(summary_text, sel.add_modifier(Modifier::BOLD))];
        if has_snapshot { spans.push(Span::styled(" · ⟲", sel.add_modifier(Modifier::BOLD))); }
        Line::from(spans).style(sel)
    } else {
        let mut spans = vec![Span::raw(" "), Span::styled(arrow, accent_style), Span::styled(summary_text, theme_text_style(theme).add_modifier(Modifier::BOLD))];
        if has_snapshot { spans.push(Span::styled(" · ⟲", Style::default().fg(theme.accent).add_modifier(Modifier::BOLD))); }
        Line::from(spans)
    };
    if selected {
        let pad = max_width.saturating_sub(line.width());
        if pad > 0 { line.spans.push(Span::styled(" ".repeat(pad), selection_row_style(theme))); }
    }
    WrappableLine::plain(line)
}

fn span_label(span: &ExecutionSpan) -> String {
    let raw = span.name.trim();
    if raw.is_empty() { return span.kind.as_str().to_string(); }
    if span.kind == SpanKind::WaitPermission && !raw.to_ascii_lowercase().starts_with("wait") { format!("wait: {raw}") } else { raw.to_string() }
}

fn render_span_waterfall_line(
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
    let bar_w = if max_width >= 75 { (max_width / 4).clamp(14, 24) } else if max_width >= 48 { 10 } else if max_width >= 32 { 6 } else { 0 };
    let label_w = if max_width >= 75 { (max_width / 4).clamp(16, 24) } else { (max_width / 3).clamp(10, 16) };

    let label = truncate_single_line(&format!("{fold_glyph}{}", span_label(span)), label_w);
    let label_pad = label_w.saturating_sub(display_width(&label));
    let end_ms = span.ended_at_ms.unwrap_or(now_ms);
    let dur_str = format!("{:>7}", format_duration_ms(span.duration_ms(now_ms)));
    let (bar_start, bar_len, bar_rendered) = render_waterfall_bar(
        view.turn_start_ms, view.turn_span_ms, span.started_at_ms, end_ms, bar_w, !span.phase.is_terminal(),
    );

    let summary_raw = if span.kind == SpanKind::Subagent && !view.subagent_expanded {
        summarize_subagent_children(view.subagent_children)
    } else if let Some(text) = span.summary.as_deref().or(span.error.as_deref()).map(str::trim).filter(|s| !s.is_empty()) {
        format!("{text} {}", phase_glyph(span.phase))
    } else {
        phase_glyph(span.phase).to_string()
    };

    let snap_w = if has_snapshot { 2 } else { 0 };
    let fixed_w = display_width(connector) + label_w + if bar_w > 0 { bar_w + 4 } else { 2 } + display_width(&dur_str) + snap_w + 2;
    let summary_budget = max_width.saturating_sub(fixed_w);
    let summary = if summary_budget >= 2 { truncate_single_line(&summary_raw, summary_budget) } else { String::new() };

    let p_color = phase_color(span.phase, theme);
    let muted = Style::default().fg(theme.muted);
    let sel_style = selection_row_style(theme);
    let style_for = |base: Style| if selected { sel_style } else { base };

    let mut spans = vec![
        Span::styled(connector, style_for(muted)),
        Span::styled(label, style_for(theme_text_style(theme).add_modifier(Modifier::BOLD))),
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
        if !lead.is_empty() { spans.push(Span::styled(lead, style_for(muted))); }
        spans.push(Span::styled(fill, if selected { sel_style.fg(p_color) } else { Style::default().fg(p_color) }));
        if !tail.is_empty() { spans.push(Span::styled(tail, style_for(muted))); }
        spans.push(Span::styled("│ ", style_for(muted)));
    } else {
        spans.push(Span::styled("  ", style_for(muted)));
    }
    spans.push(Span::styled(dur_str, style_for(muted)));
    if has_snapshot {
        let badge_style = if selected { sel_style.add_modifier(Modifier::BOLD) } else { Style::default().fg(theme.accent).add_modifier(Modifier::BOLD) };
        spans.push(Span::styled(" ⟲", badge_style));
    }
    if !summary.is_empty() {
        spans.push(Span::styled("  ", style_for(muted)));
        let sum_style = if selected { sel_style } else if span.phase == SpanPhase::Failed { Style::default().fg(theme.error) } else { muted };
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

pub(super) fn file_url_for_path(raw: &str, thread_cwd: Option<&str>) -> Option<String> {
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
        return Some(format!("file://{}", percent_encode_file_path(&normalized, true)));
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
    Some(format!("file://{}", percent_encode_file_path(&normalized, false)))
}

fn rail_row(rail: Style, rest: Vec<Span<'static>>) -> WrappableLine {
    let mut spans = Vec::with_capacity(rest.len() + 1);
    spans.push(Span::styled("   │ ", rail));
    spans.extend(rest);
    WrappableLine::plain(Line::from(spans))
}

fn push_drilldown_card_lines(
    span: &ExecutionSpan,
    snapshot: Option<&WorkspaceSnapshot>,
    thread_cwd: Option<&str>,
    now_ms: u64,
    theme: &ThemePalette,
    next_link_id: &mut u32,
    out: &mut Vec<WrappableLine>,
) {
    let rail = Style::default().fg(theme.accent);
    let label = Style::default().fg(theme.muted);
    let value = theme_text_style(theme);
    let dur = format_duration_ms(span.duration_ms(now_ms));

    out.push(WrappableLine::plain(Line::from(vec![
        Span::styled("   ╭─ ", rail),
        Span::styled(format!("{} · {}", span.kind.as_str(), span.name), value.add_modifier(Modifier::BOLD)),
        Span::styled(" · ", label),
        Span::styled(span.phase.as_str().to_string(), Style::default().fg(phase_color(span.phase, theme)).add_modifier(Modifier::BOLD)),
        Span::styled(format!(" · {dur}"), label),
    ])));

    if span.input_tokens.is_some() || span.output_tokens.is_some() {
        let tok = format!("{} in / {} out", format_tokens_compact(span.input_tokens.unwrap_or(0)), format_tokens_compact(span.output_tokens.unwrap_or(0)));
        out.push(rail_row(rail, vec![Span::styled("Tokens:    ", label), Span::styled(tok, value)]));
    }
    if let Some(code) = span.exit_code {
        let code_color = if code == 0 { theme.success } else { theme.error };
        out.push(rail_row(rail, vec![Span::styled("Exit code: ", label), Span::styled(code.to_string(), Style::default().fg(code_color).add_modifier(Modifier::BOLD))]));
    }
    if let Some(trimmed) = span.error.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
        out.push(rail_row(rail, vec![Span::styled("Error:     ", label), Span::styled(trimmed.to_string(), Style::default().fg(theme.error))]));
    }

    let mut has_detail = false;
    if let Some(detail) = span.detail.as_deref().filter(|d| !d.trim().is_empty()) {
        has_detail = true;
        let (detail_lines, omitted) = truncate_detail_lines(detail, MAX_DRILLDOWN_DETAIL_LINES);
        for line_text in detail_lines {
            out.push(rail_row(rail, vec![Span::styled(line_text, value)]));
        }
        if omitted > 0 {
            out.push(rail_row(rail, vec![Span::styled(format!("… +{omitted} more lines · [y] copy full detail"), rail)]));
        }
    }

    let link_style = rail.add_modifier(Modifier::UNDERLINED);
    let mut file_idx = 0usize;
    for path in &span.file_paths {
        let Some(url) = file_url_for_path(path, thread_cwd) else { continue };
        let prefix_label = if file_idx == 0 { "File:      " } else { "           " };
        file_idx += 1;
        let col_start = str_display_width("   │ ") + str_display_width(prefix_label);
        let link_w = str_display_width(&url);
        let mut wline = rail_row(rail, vec![Span::styled(prefix_label, label), Span::styled(url.clone(), link_style)]);
        if link_w > 0 {
            *next_link_id = next_link_id.saturating_add(1);
            wline.link_ranges.push(LinkRange { id: *next_link_id, col_start, col_end: col_start + link_w - 1, url: Arc::<str>::from(url) });
        }
        out.push(wline);
    }

    if let Some(snap) = snapshot {
        out.push(rail_row(rail, super::snapshots_pane::format_checkpoint_rail_spans(snap, theme)));
    }

    let footer_hint = match (snapshot.is_some(), has_detail) {
        (true, true) => " [f] fork · [s] timeline · [y] copy full detail · Enter close",
        (true, false) => " [f] fork · [s] timeline · Enter close",
        (false, true) => " [s] timeline · [y] copy full detail · Enter close",
        (false, false) => " [s] timeline · Enter close",
    };
    out.push(WrappableLine::plain(Line::from(vec![Span::styled("   ╰─", rail), Span::styled(footer_hint, label)])));
}

fn build_trace_body_lines(input: &TracePaneRenderInput<'_>, inner_width: usize) -> (Vec<WrappableLine>, Option<(usize, usize)>) {
    if input.loading && input.spans.is_empty() {
        return (vec![
            WrappableLine::plain(Line::raw("")),
            WrappableLine::plain(Line::from(Span::styled("  ● Loading execution trace spans...", Style::default().fg(input.theme.accent)))),
        ], None);
    }
    if input.spans.is_empty() {
        return (vec![
            WrappableLine::plain(Line::raw("")),
            WrappableLine::plain(Line::from(Span::styled("  No execution spans recorded yet.", theme_text_style(input.theme).add_modifier(Modifier::BOLD)))),
            WrappableLine::plain(Line::from(Span::styled("  Spans record automatically as turns, tools, and subagents execute.", Style::default().fg(input.theme.muted)))),
        ], None);
    }

    let turns = group_turns(input.spans, input.now_ms);
    let rows = flatten_visible_rows(&turns, input.expanded_turns, input.expanded_subagents);
    let clamped_selected = if rows.is_empty() { 0 } else { input.selected_row.min(rows.len() - 1) };
    let mut out = Vec::with_capacity(rows.len() + 16);
    let mut selected_raw_range = None;
    let mut next_link_id = 0u32;

    for (idx, row) in rows.iter().enumerate() {
        let is_selected = idx == clamped_selected;
        let start_raw = out.len();
        match &row.kind {
            TraceRowKind::Turn(turn) => out.push(render_turn_header_line(
                turn, input.expanded_turns.contains(turn.trace_id), is_selected,
                find_turn_snapshot(input.snapshots, turn.trace_id).is_some(), inner_width, input.theme,
            )),
            TraceRowKind::Span(view) => out.push(render_span_waterfall_line(
                view, is_selected, find_span_snapshot(input.snapshots, view.span).is_some(),
                input.now_ms, inner_width, input.theme,
            )),
        }
        if is_selected && input.drilldown_open {
            if let Some(span) = row.target_span {
                let row_snap = match &row.kind {
                    TraceRowKind::Turn(turn) => find_turn_snapshot(input.snapshots, turn.trace_id),
                    TraceRowKind::Span(view) => find_span_snapshot(input.snapshots, view.span),
                };
                push_drilldown_card_lines(span, row_snap, input.thread_cwd.as_deref(), input.now_ms, input.theme, &mut next_link_id, &mut out);
            }
        }
        if is_selected {
            selected_raw_range = Some((start_raw, out.len().saturating_sub(1)));
        }
    }
    (out, selected_raw_range)
}

#[allow(clippy::too_many_arguments)]
pub fn render_state_trace_pane(
    f: &mut Frame,
    area: Rect,
    state: &crate::app::AppState,
    theme: &ThemePalette,
    trace: &crate::app::TraceInspectorState,
    borders: Borders,
    pane_focused: bool,
    capture_lines: bool,
) -> TracePaneRenderResult {
    let thread_title = state
        .thread_store
        .threads
        .iter()
        .find(|t| t.id == trace.thread_id)
        .map(|t| state.display_title_for(&t.id, &t.title))
        .unwrap_or_else(|| trace.thread_id.clone());
    render_trace_pane(
        f,
        area,
        TracePaneRenderInput {
            thread_title: &thread_title,
            spans: &trace.spans,
            snapshots: state.snapshots_for_thread(&trace.thread_id),
            expanded_turns: &trace.expanded_turns,
            expanded_subagents: &trace.expanded_subagents,
            selected_row: trace.selected_row,
            drilldown_open: trace.drilldown_open,
            scroll_y: trace.scroll_y,
            auto_follow: trace.auto_follow,
            ensure_selected_visible: trace.ensure_selected_visible,
            thread_cwd: state.effective_thread_cwd(&trace.thread_id),
            now_ms: crate::status::now_epoch_ms(),
            loading: trace.loading,
            capture_lines,
            is_focused: pane_focused,
            borders,
            theme,
        },
    )
}

pub fn render_trace_pane(f: &mut Frame, area: Rect, input: TracePaneRenderInput<'_>) -> TracePaneRenderResult {
    if area.width == 0 || area.height == 0 { return empty_render_result(); }
    let turns = group_turns(input.spans, input.now_ms);
    let total_duration_ms: u64 = turns.iter().map(|t| t.duration_ms).sum();
    let (title, right_title) = format_header_title(input.thread_title, turns.len(), total_duration_ms, area.width.saturating_sub(2) as usize, input.theme);
    let mut block = rounded_block_styled(input.theme, input.borders, themed_border_style(input.theme, input.is_focused)).title(title);
    if let Some(right_badge) = right_title { block = block.title_top(right_badge.right_aligned()); }
    if area.width >= 30 && area.height >= 4 {
        let (mode_label, mode_color) = if input.auto_follow { (" FOLLOW", input.theme.accent) } else { (" PAUSED", input.theme.warning) };
        let footer = Line::from(vec![Span::styled(mode_label, Style::default().fg(mode_color).add_modifier(Modifier::BOLD)), Span::styled(" · Esc back ", Style::default().fg(input.theme.muted))]);
        block = block.title_bottom(footer.right_aligned());
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 { return empty_render_result(); }

    let width = inner.width as usize;
    let (raw_lines, selected_raw_range) = build_trace_body_lines(&input, width);
    let mut wrapped = Vec::with_capacity(raw_lines.len());
    let mut meta = Vec::with_capacity(raw_lines.len());
    let mut raw_wrapped_ranges = Vec::with_capacity(raw_lines.len());
    for wline in raw_lines {
        let start = wrapped.len();
        let (mut w, mut m) = wrap_tagged_lines_with_meta(vec![wline], width);
        wrapped.append(&mut w);
        meta.append(&mut m);
        raw_wrapped_ranges.push((start, wrapped.len().saturating_sub(1)));
    }
    let viewport_h = inner.height as usize;
    let max_scroll = wrapped.len().saturating_sub(viewport_h);
    let mut scroll_y = if input.auto_follow && input.selected_row == 0 {
        0
    } else {
        input.scroll_y.min(max_scroll)
    };
    if input.auto_follow || input.ensure_selected_visible {
        if let Some((raw_start, raw_end)) = selected_raw_range {
            if let (Some(&(sel_start, _)), Some(&(_, sel_end))) = (
                raw_wrapped_ranges.get(raw_start),
                raw_wrapped_ranges.get(raw_end),
            ) {
                if sel_end >= scroll_y.saturating_add(viewport_h) {
                    scroll_y = sel_end
                        .saturating_add(1)
                        .saturating_sub(viewport_h)
                        .min(sel_start);
                }
                if sel_start < scroll_y {
                    scroll_y = sel_start;
                }
                scroll_y = scroll_y.min(max_scroll);
            }
        }
    }
    let start = scroll_y.min(wrapped.len());
    let end = start.saturating_add(viewport_h).min(wrapped.len());
    f.render_widget(Paragraph::new(wrapped[start..end].to_vec()).scroll((0, 0)), inner);
    let (lines, meta) = if input.capture_lines { (Arc::new(wrapped), Arc::new(meta)) } else { (Arc::new(Vec::new()), Arc::new(Vec::new())) };
    TracePaneRenderResult { scroll_y, max_scroll, inner_rect: Some(inner), lines, meta }
}
