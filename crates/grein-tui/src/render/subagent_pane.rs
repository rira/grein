use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex, OnceLock};

use lru::LruCache;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Borders, Paragraph};
use ratatui::Frame;

use crate::app::render_cache::theme_fingerprint;
use crate::app::{AppState, FocusedPane};
use crate::engine_port::{
    SubagentSnapshot, SubagentStatus, SubagentTranscriptEntry, SubagentTranscriptEntryKind,
    SubagentTranscriptSnapshot,
};
use crate::markdown::{
    default_ansi_renderer, default_markdown_parser, str_display_width, wrap_tagged_lines_with_meta,
    LineMeta, WrappableLine,
};
use crate::selection::{apply_selection_highlight, SelectionPane};
use crate::split::SlotId;
use crate::status::now_epoch_ms;
use crate::syntax::default_highlighter;
use crate::theme::ThemePalette;

use super::chrome::format_subagent_elapsed;
use super::layout::{
    right_pane_border_style_for_slot, right_pane_selection_colors, rounded_block_styled,
    theme_text_style,
};

const SUBAGENT_BODY_CACHE_CAPACITY: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SubagentBodyCacheKey {
    content_fp: u64,
    content_len: usize,
    max_width: usize,
    theme_fp: u64,
}

type SubagentBodyCacheValue = (Arc<Vec<Line<'static>>>, Arc<Vec<LineMeta>>);
type SubagentBodyCache = LruCache<SubagentBodyCacheKey, SubagentBodyCacheValue>;

static SUBAGENT_BODY_CACHE: OnceLock<Mutex<SubagentBodyCache>> = OnceLock::new();

fn subagent_body_cache() -> &'static Mutex<SubagentBodyCache> {
    SUBAGENT_BODY_CACHE.get_or_init(|| {
        Mutex::new(LruCache::new(
            NonZeroUsize::new(SUBAGENT_BODY_CACHE_CAPACITY).expect("non-zero LRU capacity"),
        ))
    })
}

fn subagent_status_tag(status: SubagentStatus) -> u8 {
    match status {
        SubagentStatus::Running => 0,
        SubagentStatus::Completed => 1,
        SubagentStatus::Failed => 2,
    }
}

fn subagent_entry_kind_tag(kind: SubagentTranscriptEntryKind) -> u8 {
    match kind {
        SubagentTranscriptEntryKind::Thought => 0,
        SubagentTranscriptEntryKind::ToolCall => 1,
        SubagentTranscriptEntryKind::Message => 2,
        SubagentTranscriptEntryKind::Error => 3,
        SubagentTranscriptEntryKind::Status => 4,
    }
}

fn subagent_body_cache_key(
    view: &ResolvedSubagentView<'_>,
    elapsed: Option<&str>,
    max_width: usize,
    theme: &ThemePalette,
) -> SubagentBodyCacheKey {
    let mut h = DefaultHasher::new();
    let mut content_len = 0usize;
    match view.snapshot {
        Some(snap) if !snap.entries.is_empty() => {
            0u8.hash(&mut h);
            snap.truncated.hash(&mut h);
            snap.entries.len().hash(&mut h);
            for entry in &snap.entries {
                subagent_entry_kind_tag(entry.kind).hash(&mut h);
                entry.title.hash(&mut h);
                content_len = content_len.saturating_add(entry.title.len());
                entry.detail.as_deref().hash(&mut h);
                if let Some(detail) = entry.detail.as_deref() {
                    content_len = content_len.saturating_add(detail.len());
                }
            }
        }
        Some(snap) if snap.has_rich_log => {
            1u8.hash(&mut h);
            (view.status == SubagentStatus::Running).hash(&mut h);
        }
        _ => {
            2u8.hash(&mut h);
            view.snapshot.is_some().hash(&mut h);
            view.role.hash(&mut h);
            view.agent_type.hash(&mut h);
            view.model.hash(&mut h);
            subagent_status_tag(view.status).hash(&mut h);
            elapsed.hash(&mut h);
            view.activity.hash(&mut h);
            content_len = view.role.len()
                + view.agent_type.len()
                + view.model.len()
                + view.activity.map_or(0, str::len)
                + elapsed.map_or(0, str::len);
        }
    }
    SubagentBodyCacheKey {
        content_fp: h.finish(),
        content_len,
        max_width,
        theme_fp: theme_fingerprint(theme),
    }
}

fn build_subagent_wrapped_cached_in(
    cache: &Mutex<SubagentBodyCache>,
    view: &ResolvedSubagentView<'_>,
    elapsed: Option<&str>,
    max_width: usize,
    theme: &ThemePalette,
) -> SubagentBodyCacheValue {
    let key = subagent_body_cache_key(view, elapsed, max_width, theme);
    {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((lines, meta)) = guard.get(&key) {
            return (Arc::clone(lines), Arc::clone(meta));
        }
    }
    let raw_lines = build_subagent_body_lines(view, elapsed, max_width, theme);
    let (wrapped, meta) = wrap_tagged_lines_with_meta(raw_lines, max_width);
    let value = (Arc::new(wrapped), Arc::new(meta));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    guard.put(key, (Arc::clone(&value.0), Arc::clone(&value.1)));
    value
}

pub(super) struct SubagentPaneRenderResult {
    pub(super) scroll_y: usize,
    pub(super) max_scroll: usize,
    pub(super) inner_rect: Option<Rect>,
    pub(super) lines: Arc<Vec<Line<'static>>>,
    pub(super) meta: Arc<Vec<LineMeta>>,
}

pub(super) struct SubagentPaneOptions<'a> {
    pub(super) parent_thread_id: &'a str,
    pub(super) subagent_id: &'a str,
    pub(super) borders: Borders,
    pub(super) pane_focused: bool,
    pub(super) selection_active: bool,
    pub(super) slot_id: Option<SlotId>,
    pub(super) slot_badge: Option<&'a str>,
    pub(super) capture_lines: bool,
}

struct ResolvedSubagentView<'a> {
    role: &'a str,
    agent_type: &'a str,
    model: &'a str,
    status: SubagentStatus,
    started_at_ms: u64,
    completed_at_ms: Option<u64>,
    activity: Option<&'a str>,
    snapshot: Option<&'a SubagentTranscriptSnapshot>,
}

fn non_empty_trimmed(opt: Option<&str>) -> Option<&str> {
    opt.map(str::trim).filter(|s| !s.is_empty())
}

fn resolve_display_role<'a>(role: Option<&'a str>, agent_type: Option<&'a str>) -> &'a str {
    non_empty_trimmed(role)
        .or_else(|| non_empty_trimmed(agent_type))
        .unwrap_or("subagent")
}

fn resolve_subagent_view<'a>(
    state: &'a AppState,
    parent_thread_id: &str,
    subagent_id: &str,
) -> ResolvedSubagentView<'a> {
    let live: Option<&SubagentSnapshot> = state
        .thread_store
        .thread_subagents
        .get(parent_thread_id)
        .and_then(|list| list.iter().find(|s| s.id == subagent_id));
    let snapshot = state
        .interaction
        .inspected_subagent_snapshot
        .as_ref()
        .filter(|s| s.thread_id == parent_thread_id && s.subagent_id == subagent_id);

    let role = resolve_display_role(
        live.map(|s| s.role.as_str())
            .or_else(|| snapshot.map(|s| s.role.as_str())),
        live.map(|s| s.agent_type.as_str())
            .or_else(|| snapshot.map(|s| s.agent_type.as_str())),
    );
    let agent_type = non_empty_trimmed(
        live.map(|s| s.agent_type.as_str())
            .or_else(|| snapshot.map(|s| s.agent_type.as_str())),
    )
    .unwrap_or("subagent");
    let model = non_empty_trimmed(
        live.and_then(|s| s.model.as_deref())
            .or_else(|| snapshot.and_then(|s| s.model.as_deref())),
    )
    .unwrap_or("default");
    let status = live
        .map(|s| s.status)
        .or_else(|| snapshot.map(|s| s.status))
        .unwrap_or(SubagentStatus::Running);
    let started_at_ms = live
        .map(|s| s.started_at_ms)
        .filter(|&ts| ts > 0)
        .or_else(|| snapshot.map(|s| s.started_at_ms))
        .unwrap_or(0);
    let completed_at_ms = live
        .and_then(|s| s.completed_at_ms)
        .or_else(|| snapshot.and_then(|s| s.completed_at_ms));
    let activity = non_empty_trimmed(
        live.and_then(|s| s.activity.as_deref())
            .or_else(|| snapshot.and_then(|s| s.activity.as_deref())),
    );

    ResolvedSubagentView {
        role,
        agent_type,
        model,
        status,
        started_at_ms,
        completed_at_ms,
        activity,
        snapshot,
    }
}

fn status_badge(status: SubagentStatus, theme: &ThemePalette) -> (&'static str, Color) {
    match status {
        SubagentStatus::Running => ("● running", theme.accent),
        SubagentStatus::Completed => ("✓ done", theme.success),
        SubagentStatus::Failed => ("✗ failed", theme.error),
    }
}

fn push_title_prefix(
    spans: &mut Vec<Span<'static>>,
    slot_prefix: Option<&str>,
    role: &str,
    theme: &ThemePalette,
) {
    let accent_bold = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let bold_text = theme_text_style(theme).add_modifier(Modifier::BOLD);
    spans.push(Span::raw(" "));
    if let Some(prefix) = slot_prefix {
        spans.push(Span::styled(prefix.to_string(), accent_bold));
    }
    spans.push(Span::styled("◈ ", accent_bold));
    spans.push(Span::styled(role.to_string(), bold_text));
}

fn format_header_title(
    view: &ResolvedSubagentView<'_>,
    elapsed: Option<&str>,
    slot_badge: Option<&str>,
    max_width: usize,
    theme: &ThemePalette,
) -> (Line<'static>, Option<Line<'static>>) {
    let (badge, badge_color) = status_badge(view.status, theme);
    let muted = Style::default().fg(theme.muted);
    let slot_prefix = slot_badge
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("{s} · "));
    let badge_style = Style::default()
        .fg(badge_color)
        .add_modifier(Modifier::BOLD);

    let mut full_spans = Vec::new();
    push_title_prefix(&mut full_spans, slot_prefix.as_deref(), view.role, theme);
    let meta_segment = match elapsed {
        Some(elapsed) => format!(" · {} · {elapsed} · ", view.model),
        None => format!(" · {} · ", view.model),
    };
    full_spans.push(Span::styled(meta_segment, muted));
    full_spans.push(Span::styled(badge, badge_style));
    full_spans.push(Span::styled(" · READ-ONLY ", muted));
    let full_line = Line::from(full_spans);
    if full_line.width() <= max_width {
        return (full_line, None);
    }

    let mut left_spans = Vec::new();
    push_title_prefix(&mut left_spans, slot_prefix.as_deref(), view.role, theme);
    left_spans.push(Span::raw(" "));
    let right_badge = Line::from(vec![
        Span::styled(format!(" {badge}"), badge_style),
        Span::styled(" · READ-ONLY ", muted),
    ]);
    (Line::from(left_spans), Some(right_badge))
}

fn prepend_prefix_to_wrappable(
    mut item: WrappableLine,
    prefix_span: Span<'static>,
    prefix_w: usize,
) -> WrappableLine {
    let mut spans = Vec::with_capacity(item.line.spans.len() + 1);
    spans.push(prefix_span);
    spans.extend(item.line.spans);
    item.line.spans = spans;
    item.shift_cols(prefix_w);
    item
}

#[allow(clippy::too_many_arguments)]
fn render_prefixed_markdown_lines(
    text: &str,
    max_width: usize,
    base_style: Style,
    first_prefix: Span<'static>,
    cont_prefix: &str,
    prefix_w: usize,
    theme: &ThemePalette,
    out: &mut Vec<WrappableLine>,
) {
    let content_w = max_width.saturating_sub(prefix_w).max(1);
    let parsed = default_markdown_parser().render_document(
        text,
        Some(content_w),
        theme,
        base_style,
        false,
        default_highlighter(),
        default_ansi_renderer(),
    );
    if parsed.is_empty() {
        out.push(WrappableLine::plain(Line::from(first_prefix)));
        return;
    }
    let mut first = Some(first_prefix);
    for item in parsed {
        let pfx = first
            .take()
            .unwrap_or_else(|| Span::raw(cont_prefix.to_string()));
        out.push(prepend_prefix_to_wrappable(item, pfx, prefix_w));
    }
}

fn push_rich_entry_lines(
    lines: &mut Vec<WrappableLine>,
    entry: &SubagentTranscriptEntry,
    max_width: usize,
    theme: &ThemePalette,
) {
    let (prefix, tag_color, title_style, detail_style) = match entry.kind {
        SubagentTranscriptEntryKind::Thought => (
            " thought · ",
            theme.muted,
            Style::default()
                .fg(theme.muted)
                .add_modifier(Modifier::ITALIC),
            Style::default().fg(theme.muted),
        ),
        SubagentTranscriptEntryKind::ToolCall => (
            " tool · ",
            theme.accent,
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
            theme_text_style(theme),
        ),
        SubagentTranscriptEntryKind::Message => (
            " msg · ",
            theme.success,
            theme_text_style(theme).add_modifier(Modifier::BOLD),
            theme_text_style(theme),
        ),
        SubagentTranscriptEntryKind::Error => (
            " ✗ error · ",
            theme.error,
            Style::default()
                .fg(theme.error)
                .add_modifier(Modifier::BOLD),
            Style::default().fg(theme.error),
        ),
        SubagentTranscriptEntryKind::Status => (
            " ● status · ",
            theme.warning,
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
            Style::default().fg(theme.muted),
        ),
    };

    let title_text = if entry.title.trim().is_empty() {
        "..."
    } else {
        entry.title.trim()
    };
    let prefix_w = str_display_width(prefix);
    let cont_indent = " ".repeat(prefix_w);
    render_prefixed_markdown_lines(
        title_text,
        max_width,
        title_style,
        Span::styled(
            prefix,
            Style::default().fg(tag_color).add_modifier(Modifier::BOLD),
        ),
        &cont_indent,
        prefix_w,
        theme,
        lines,
    );

    if let Some(detail) = entry.detail.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        render_prefixed_markdown_lines(
            detail,
            max_width,
            detail_style,
            Span::raw("   "),
            "   ",
            3,
            theme,
            lines,
        );
    }
    lines.push(WrappableLine::plain(Line::raw("")));
}

fn push_fallback_status_card(
    lines: &mut Vec<WrappableLine>,
    view: &ResolvedSubagentView<'_>,
    elapsed: Option<&str>,
    theme: &ThemePalette,
) {
    let muted = Style::default().fg(theme.muted);
    let label_style = Style::default().fg(theme.muted);
    let value_style = theme_text_style(theme);
    let (badge, badge_color) = status_badge(view.status, theme);
    let activity_text = view.activity.unwrap_or("idle");

    lines.push(WrappableLine::plain(Line::raw("")));
    let mut rows = vec![
        (" Role:     ", view.role, value_style.add_modifier(Modifier::BOLD)),
        (" Type:     ", view.agent_type, value_style),
        (" Model:    ", view.model, value_style),
        (
            " Status:   ",
            badge,
            Style::default()
                .fg(badge_color)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(elapsed) = elapsed {
        rows.push((" Elapsed:  ", elapsed, value_style));
    }
    rows.push((" Activity: ", activity_text, value_style));
    for (label, value, style) in rows {
        lines.push(WrappableLine::plain(Line::from(vec![
            Span::styled(label, label_style),
            Span::styled(value.to_string(), style),
        ])));
    }
    lines.push(WrappableLine::plain(Line::raw("")));

    let note = if view.snapshot.is_none() {
        " Loading subagent transcript — live status updates automatically."
    } else if view.status == SubagentStatus::Running {
        " Streaming status — waiting for detailed transcript entries."
    } else {
        " Detailed local logs aren't exposed by this provider; live status and activity are shown above."
    };
    lines.push(WrappableLine::plain(Line::from(Span::styled(note, muted))));
}

fn build_subagent_body_lines(
    view: &ResolvedSubagentView<'_>,
    elapsed: Option<&str>,
    max_width: usize,
    theme: &ThemePalette,
) -> Vec<WrappableLine> {
    let mut lines = Vec::new();
    match view.snapshot {
        Some(snap) if !snap.entries.is_empty() => {
            if snap.truncated {
                lines.push(WrappableLine::plain(Line::from(Span::styled(
                    " ... showing most recent entries",
                    Style::default()
                        .fg(theme.muted)
                        .add_modifier(Modifier::ITALIC),
                ))));
                lines.push(WrappableLine::plain(Line::raw("")));
            }
            for entry in &snap.entries {
                push_rich_entry_lines(&mut lines, entry, max_width, theme);
            }
        }
        Some(snap) if snap.has_rich_log => {
            let empty_msg = if view.status == SubagentStatus::Running {
                " Waiting for subagent transcript entries..."
            } else {
                " No subagent transcript entries recorded."
            };
            lines.push(WrappableLine::plain(Line::from(Span::styled(
                empty_msg,
                Style::default().fg(theme.muted),
            ))));
        }
        _ => {
            push_fallback_status_card(&mut lines, view, elapsed, theme);
        }
    }
    lines
}

pub(super) fn render_subagent_inspector_pane(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &ThemePalette,
    opts: SubagentPaneOptions<'_>,
) -> SubagentPaneRenderResult {
    if area.width == 0 || area.height == 0 {
        return SubagentPaneRenderResult {
            scroll_y: 0,
            max_scroll: 0,
            inner_rect: None,
            lines: Arc::new(Vec::new()),
            meta: Arc::new(Vec::new()),
        };
    }

    let view = resolve_subagent_view(state, opts.parent_thread_id, opts.subagent_id);
    let elapsed = format_subagent_elapsed(
        view.started_at_ms,
        view.completed_at_ms,
        view.status,
        now_epoch_ms(),
    );
    let (title, right_title) = format_header_title(
        &view,
        elapsed.as_deref(),
        opts.slot_badge,
        area.width.saturating_sub(2) as usize,
        theme,
    );
    let border_style = right_pane_border_style_for_slot(
        state,
        theme,
        FocusedPane::Transcript,
        opts.slot_id,
        opts.pane_focused,
    );

    let follow_hint = match (
        view.status == SubagentStatus::Running,
        state.interaction.subagent_inspector_scroll.auto_follow,
    ) {
        (true, true) => " streaming · auto-follow · PgUp scroll · Esc back ",
        (true, false) => " streaming · paused · End follow · Esc back ",
        (false, true) => " auto-follow · PgUp scroll · Esc back ",
        (false, false) => " paused · End follow · Esc back ",
    };
    let footer = Line::from(Span::styled(follow_hint, Style::default().fg(theme.muted)));

    let mut block = rounded_block_styled(theme, opts.borders, border_style).title(title);
    if let Some(right_badge) = right_title {
        block = block.title_top(right_badge.right_aligned());
    }
    if area.width >= 30 && area.height >= 4 {
        block = block.title_bottom(footer.right_aligned());
    }

    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return SubagentPaneRenderResult {
            scroll_y: 0,
            max_scroll: 0,
            inner_rect: None,
            lines: Arc::new(Vec::new()),
            meta: Arc::new(Vec::new()),
        };
    }

    let (wrapped, meta) = build_subagent_wrapped_cached_in(
        subagent_body_cache(),
        &view,
        elapsed.as_deref(),
        inner.width as usize,
        theme,
    );
    let max_scroll = wrapped.len().saturating_sub(inner.height as usize);
    let scroll_y = if state.interaction.subagent_inspector_scroll.auto_follow {
        max_scroll
    } else {
        state
            .interaction
            .subagent_inspector_scroll
            .scroll_y
            .min(max_scroll)
    };

    let start = scroll_y.min(wrapped.len());
    let end = start
        .saturating_add(inner.height as usize)
        .min(wrapped.len());
    let visible_lines = wrapped[start..end].to_vec();
    let cached_lines = if opts.capture_lines {
        wrapped
    } else {
        Arc::new(Vec::new())
    };
    let cached_meta = if opts.capture_lines {
        meta
    } else {
        Arc::new(Vec::new())
    };

    f.render_widget(Paragraph::new(visible_lines).scroll((0, 0)), inner);

    if opts.selection_active {
        if let Some(ref sel) = state.interaction.pane_selection {
            if sel.pane == SelectionPane::SubagentInspector {
                let (sel_bg, sel_fg) =
                    right_pane_selection_colors(state, theme, FocusedPane::Transcript);
                apply_selection_highlight(f.buffer_mut(), inner, scroll_y, sel, sel_bg, sel_fg);
            }
        }
    }

    SubagentPaneRenderResult {
        scroll_y,
        max_scroll,
        inner_rect: Some(inner),
        lines: cached_lines,
        meta: cached_meta,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;
    use crate::engine_port::{SubagentSnapshot, SubagentTranscriptEntry, SubagentTranscriptEntryKind};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn render_pane_text(app: &App, width: u16, height: u16, slot_badge: Option<&str>) -> (String, usize, usize) {
        let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
        let theme = app.ui_prefs.theme_palette.clone();
        let (parent_id, sa_id) = app.interaction.inspected_subagent.as_ref().unwrap();
        let mut res_scroll = 0usize;
        let mut res_max = 0usize;
        term.draw(|f| {
            let res = render_subagent_inspector_pane(
                f,
                f.area(),
                app,
                &theme,
                SubagentPaneOptions {
                    parent_thread_id: parent_id,
                    subagent_id: sa_id,
                    borders: Borders::ALL,
                    pane_focused: true,
                    selection_active: false,
                    slot_id: None,
                    slot_badge,
                    capture_lines: false,
                },
            );
            res_scroll = res.scroll_y;
            res_max = res.max_scroll;
        })
        .unwrap();
        let buf = term.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        (out, res_scroll, res_max)
    }

    fn mk_entry(kind: SubagentTranscriptEntryKind, title: &str, detail: Option<&str>) -> SubagentTranscriptEntry {
        SubagentTranscriptEntry {
            kind,
            title: title.to_string(),
            detail: detail.map(str::to_string),
            timestamp_ms: None,
        }
    }

    #[test]
    fn renders_rich_log_entries_truncated_banner_and_header_without_emoji() {
        let mut app = App::new();
        app.thread_store.thread_subagents.insert(
            "a1".to_string(),
            vec![SubagentSnapshot {
                id: "sa-1".to_string(),
                role: "Explorer".to_string(),
                agent_type: "research".to_string(),
                model: Some("sonnet".to_string()),
                activity: Some("reading".to_string()),
                status: SubagentStatus::Running,
                started_at_ms: 0,
                completed_at_ms: None,
            }],
        );
        app.inspect_subagent("a1", "sa-1");
        app.apply_subagent_transcript_loaded(
            "a1",
            "sa-1",
            Some(SubagentTranscriptSnapshot {
                thread_id: "a1".to_string(),
                subagent_id: "sa-1".to_string(),
                role: "Explorer".to_string(),
                agent_type: "research".to_string(),
                model: Some("sonnet".to_string()),
                status: SubagentStatus::Running,
                started_at_ms: 0,
                completed_at_ms: None,
                activity: Some("reading".to_string()),
                has_rich_log: true, seq: 0,
                truncated: true,
                entries: vec![
                    mk_entry(SubagentTranscriptEntryKind::Thought, "Checking module layout", None),
                    mk_entry(SubagentTranscriptEntryKind::ToolCall, "read_file", Some("src/main.rs")),
                    mk_entry(SubagentTranscriptEntryKind::Message, "Found entry point", None),
                    mk_entry(SubagentTranscriptEntryKind::Error, "Permission denied", None),
                    mk_entry(SubagentTranscriptEntryKind::Status, "Retrying", None),
                ],
            }),
        );

        // Tall terminal so top truncated note & all entries are visible
        let (out, _, _) = render_pane_text(&app, 110, 24, Some("Stage"));
        assert!(out.contains("Stage · ◈ Explorer · sonnet · 0s · ● running · READ-ONLY"), "{out}");
        assert!(out.contains("showing most recent entries"), "{out}");
        assert!(out.contains("thought · Checking module layout"), "{out}");
        assert!(out.contains("tool · read_file"), "{out}");
        assert!(out.contains("src/main.rs"), "{out}");
        assert!(out.contains("msg · Found entry point"), "{out}");
        assert!(out.contains("✗ error · Permission denied"), "{out}");
        assert!(out.contains("● status · Retrying"), "{out}");
        assert!(!out.contains('\u{2716}'));
        assert!(!out.contains('\u{2699}'));
    }

    #[test]
    fn renders_fallback_card_when_has_rich_log_is_false() {
        let mut app = App::new();
        app.inspect_subagent("a1", "sa-2");
        app.apply_subagent_transcript_loaded(
            "a1",
            "sa-2",
            Some(SubagentTranscriptSnapshot {
                thread_id: "a1".to_string(),
                subagent_id: "sa-2".to_string(),
                role: "Worker".to_string(),
                agent_type: "codex".to_string(),
                model: None,
                status: SubagentStatus::Failed,
                started_at_ms: 0,
                completed_at_ms: None,
                activity: Some("build failed".to_string()),
                has_rich_log: false, seq: 0,
                truncated: false,
                entries: Vec::new(),
            }),
        );

        let (out, _, _) = render_pane_text(&app, 100, 16, None);
        assert!(out.contains("◈ Worker · default · ✗ failed · READ-ONLY"), "{out}");
        assert!(out.contains("Role:     Worker"), "{out}");
        assert!(out.contains("Type:     codex"), "{out}");
        assert!(out.contains("Model:    default"), "{out}");
        assert!(out.contains("Status:   ✗ failed"), "{out}");
        assert!(!out.contains("Elapsed:"), "{out}");
        assert!(out.contains("Activity: build failed"), "{out}");
        assert!(out.contains("aren't exposed by this provider"), "{out}");
        assert!(!out.contains('\u{2716}'));
        assert!(!out.contains('\u{2699}'));
    }

    #[test]
    fn populates_link_ranges_for_markdown_and_bare_urls_in_subagent_entries() {
        let mut app = App::new();
        app.inspect_subagent("a1", "sa-links");
        app.apply_subagent_transcript_loaded(
            "a1",
            "sa-links",
            Some(SubagentTranscriptSnapshot {
                thread_id: "a1".to_string(),
                subagent_id: "sa-links".to_string(),
                role: "Researcher".to_string(),
                agent_type: "research".to_string(),
                model: Some("sonnet".to_string()),
                status: SubagentStatus::Completed,
                started_at_ms: 0,
                completed_at_ms: None,
                activity: None,
                has_rich_log: true,
                seq: 1,
                truncated: false,
                entries: vec![mk_entry(
                    SubagentTranscriptEntryKind::Message,
                    "Read [Grein](https://grein.dev)",
                    Some("Also check https://example.org/docs/page"),
                )],
            }),
        );

        let mut term = Terminal::new(TestBackend::new(40, 14)).unwrap();
        let theme = app.ui_prefs.theme_palette.clone();
        let mut captured_lines = Arc::new(Vec::new());
        let mut captured_meta = Arc::new(Vec::new());
        term.draw(|f| {
            let res = render_subagent_inspector_pane(
                f,
                f.area(),
                &app,
                &theme,
                SubagentPaneOptions {
                    parent_thread_id: "a1",
                    subagent_id: "sa-links",
                    borders: Borders::ALL,
                    pane_focused: true,
                    selection_active: false,
                    slot_id: None,
                    slot_badge: None,
                    capture_lines: true,
                },
            );
            captured_lines = res.lines;
            captured_meta = res.meta;
        })
        .unwrap();

        let plain_lines: Vec<String> = captured_lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        let title_idx = plain_lines
            .iter()
            .position(|l| l.contains("Grein"))
            .expect("title line missing");
        let grein_col = plain_lines[title_idx].find("Grein").unwrap();
        assert_eq!(
            captured_meta[title_idx].link_at(grein_col),
            Some("https://grein.dev")
        );
        assert_eq!(captured_meta[title_idx].link_at(0), None);

        let detail_idx = plain_lines
            .iter()
            .position(|l| l.contains("https://example.org"))
            .expect("detail bare URL line missing");
        let url_col = plain_lines[detail_idx].find("https://").unwrap();
        assert_eq!(
            captured_meta[detail_idx].link_at(url_col),
            Some("https://example.org/docs/page")
        );
    }

    #[test]
    fn freezes_elapsed_timer_for_terminal_subagent_with_completed_at_ms() {
        let mut app = App::new();
        app.thread_store.thread_subagents.insert(
            "a1".to_string(),
            vec![SubagentSnapshot {
                id: "sa-done".to_string(),
                role: "Verifier".to_string(),
                agent_type: "research".to_string(),
                model: Some("sonnet".to_string()),
                activity: Some("verified".to_string()),
                status: SubagentStatus::Completed,
                started_at_ms: 10_000,
                completed_at_ms: Some(75_000),
            }],
        );
        app.inspect_subagent("a1", "sa-done");

        let (out, _, _) = render_pane_text(&app, 100, 16, None);
        assert!(
            out.contains("◈ Verifier · sonnet · 1m 05s · ✓ done · READ-ONLY"),
            "{out}"
        );
        assert!(out.contains("Elapsed:  1m 05s"), "{out}");
    }

    #[test]
    fn subagent_body_cache_ignores_elapsed_for_rich_logs_and_invalidates_on_change() {
        let cache = Mutex::new(LruCache::new(
            NonZeroUsize::new(SUBAGENT_BODY_CACHE_CAPACITY).unwrap(),
        ));
        let theme = ThemePalette::default();
        let snap = SubagentTranscriptSnapshot {
            thread_id: "a1".to_string(),
            subagent_id: "sa-cache".to_string(),
            role: "Worker".to_string(),
            agent_type: "research".to_string(),
            model: Some("sonnet".to_string()),
            status: SubagentStatus::Running,
            started_at_ms: 0,
            completed_at_ms: None,
            activity: None,
            has_rich_log: true,
            seq: 1,
            truncated: false,
            entries: vec![mk_entry(
                SubagentTranscriptEntryKind::Message,
                "Working",
                Some("```rust\nlet n = 42;\n```"),
            )],
        };
        let view = ResolvedSubagentView {
            role: "Worker",
            agent_type: "research",
            model: "sonnet",
            status: SubagentStatus::Running,
            started_at_ms: 0,
            completed_at_ms: None,
            activity: None,
            snapshot: Some(&snap),
        };
        let (l1, m1) = build_subagent_wrapped_cached_in(&cache, &view, Some("1s"), 60, &theme);
        let (l2, m2) = build_subagent_wrapped_cached_in(&cache, &view, Some("2s"), 60, &theme);
        assert!(Arc::ptr_eq(&l1, &l2));
        assert!(Arc::ptr_eq(&m1, &m2));

        let (l3, _) = build_subagent_wrapped_cached_in(&cache, &view, Some("2s"), 40, &theme);
        assert!(!Arc::ptr_eq(&l1, &l3));
    }
}
