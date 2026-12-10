use std::sync::Arc;

use crate::app::{
    compute_transcript_cache_key, search_matches_fingerprint, shorten_terminal_cwd,
    worktree_display_label, AppState, FocusedPane, SearchHighlightCacheKey, TranscriptCacheKey,
    TranscriptRenderCache,
};
use crate::engine_port::{PtyCell, PtyColor};
use crate::markdown::{LineMeta, WrappableLine};
use crate::search::{highlight_lines_with_matches, SearchDirection, TranscriptSearchState};
use crate::selection::{apply_selection_highlight, SelectionPane};
use crate::split::SlotId;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use ratatui::Frame;

use super::group_pane::format_agent_pane_title_with_pin;
use super::layout::{
    right_pane_border_style_for_slot, right_pane_selection_colors, rounded_block,
};

pub(super) struct TranscriptPaneRenderResult {
    pub(super) inner_rect: Option<Rect>,
    pub(super) max_scroll: u16,
    pub(super) scroll_y: usize,
    pub(super) updated_search: Option<TranscriptSearchState>,
    pub(super) lines: Arc<Vec<Line<'static>>>,
    pub(super) meta: Arc<Vec<LineMeta>>,
}

pub(super) struct WorktreeDiffRenderResult {
    pub(super) scroll_y: u16,
    pub(super) max_scroll: u16,
    pub(super) inner_rect: Option<Rect>,
    pub(super) lines: Arc<Vec<Line<'static>>>,
    pub(super) meta: Arc<Vec<LineMeta>>,
}

fn map_pty_color(color: PtyColor) -> Color {
    match color {
        PtyColor::Default => Color::Reset,
        PtyColor::Indexed(idx) => Color::Indexed(idx),
        PtyColor::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

fn pty_cell_style(cell: &PtyCell) -> Style {
    let mut style = Style::default()
        .fg(map_pty_color(cell.fg))
        .bg(map_pty_color(cell.bg));
    if cell.bold {
        style = style.add_modifier(Modifier::BOLD);
    }
    if cell.italic {
        style = style.add_modifier(Modifier::ITALIC);
    }
    if cell.underline {
        style = style.add_modifier(Modifier::UNDERLINED);
    }
    if cell.inverse {
        style = style.add_modifier(Modifier::REVERSED);
    }
    style
}

pub(super) fn render_terminal_pane(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    display_thread_id: &str,
    preview_title: Option<&str>,
    terminal_focused: bool,
) -> Option<Rect> {
    let borders = if state.sidebar_hidden {
        Borders::TOP | Borders::BOTTOM
    } else {
        Borders::ALL
    };
    render_terminal_pane_opts(
        f,
        area,
        state,
        display_thread_id,
        preview_title.is_some(),
        terminal_focused,
        borders,
        false,
        true,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_terminal_pane_opts(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    display_thread_id: &str,
    is_preview: bool,
    terminal_focused: bool,
    borders: Borders,
    is_pinned: bool,
    selection_active: bool,
    slot_id: Option<SlotId>,
) -> Option<Rect> {
    if area.width == 0 || area.height == 0 {
        return None;
    }

    let theme = &state.theme_palette;
    let raw_title = state
        .threads
        .iter()
        .find(|t| t.id == display_thread_id)
        .map(|t| t.title.as_str())
        .unwrap_or("Terminal");
    let parts = state.display_parts_for_elided(display_thread_id, raw_title, false);
    let short_cwd = state
        .pty_screens
        .get(display_thread_id)
        .and_then(|s| s.cwd.as_deref())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            state
                .thread_meta
                .get(display_thread_id)
                .and_then(|m| m.cwd.as_deref())
                .filter(|s| !s.trim().is_empty())
        })
        .map(shorten_terminal_cwd);

    let label = match (parts.custom_name.as_deref(), short_cwd.as_deref()) {
        (Some(name), Some(cwd)) => format!("[{name}] · {cwd}"),
        (Some(name), None) => format!("[{name}]"),
        (None, Some(cwd)) => cwd.to_string(),
        (None, None) => parts.auto_label,
    };
    let pin_prefix = if is_pinned { "📌 " } else { "" };
    let left_title = if is_preview {
        format!(" {pin_prefix}>_ {label} (Preview) ")
    } else {
        format!(" {pin_prefix}>_ {label} ")
    };
    let status_pill = match state.terminal_exit_code(display_thread_id) {
        Some(Some(0)) => Some((" ✓ exit 0 ".to_string(), theme.success)),
        Some(Some(c)) => Some((format!(" ✗ exit {c} "), theme.error)),
        Some(None) => Some((" ✓ exited ".to_string(), theme.muted)),
        None => None,
    };

    let term_border_style = right_pane_border_style_for_slot(
        state,
        FocusedPane::Terminal,
        slot_id,
        terminal_focused,
    );
    let mut block = Block::default()
        .title(left_title)
        .borders(borders)
        .border_type(BorderType::Rounded)
        .border_style(term_border_style);
    if let Some((pill, status_color)) = status_pill {
        block = block.title_top(
            Line::from(Span::styled(
                pill,
                Style::default()
                    .fg(status_color)
                    .add_modifier(Modifier::BOLD),
            ))
            .right_aligned(),
        );
    }
    if let Some(footer_line) =
        super::pane_telemetry::format_shell_footer_line(state, display_thread_id, area.width, theme)
    {
        block = block.title_bottom(footer_line.right_aligned());
    }
    if theme.panel_bg != Color::Reset {
        block = block.style(Style::default().bg(theme.panel_bg).fg(theme.text));
    }
    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return None;
    }

    let snap_opt = state
        .frozen_pty_snapshot
        .as_ref()
        .filter(|(tid, _)| tid == display_thread_id)
        .map(|(_, snap)| snap)
        .or_else(|| state.pty_screens.get(display_thread_id));

    if let Some(snap) = snap_opt {
        let buf = f.buffer_mut();
        for r in 0..inner.height {
            let Some(row) = snap.cells.get(r as usize) else {
                break;
            };
            let y = inner.y + r;
            let mut skip_cols = 0usize;
            for c in 0..inner.width {
                if skip_cols > 0 {
                    skip_cols -= 1;
                    continue;
                }
                let Some(cell) = row.get(c as usize) else {
                    break;
                };
                if cell.is_wide_continuation {
                    continue;
                }
                let x = inner.x + c;
                let style = pty_cell_style(cell);
                let raw_sym = if cell.contents.is_empty() {
                    " "
                } else {
                    cell.contents.as_str()
                };
                let vt_width: usize = if row
                    .get(c as usize + 1)
                    .is_some_and(|n| n.is_wide_continuation)
                {
                    2
                } else {
                    1
                };
                let remaining = (inner.width - c) as usize;
                if vt_width == 2 {
                    if c as usize + 1 >= inner.width as usize || remaining < 2 {
                        buf[(x, y)].set_symbol(" ").set_style(style).set_skip(false);
                    } else {
                        let w = Span::raw(raw_sym).width();
                        if w == 2 {
                            buf[(x, y)]
                                .set_symbol(raw_sym)
                                .set_style(style)
                                .set_skip(false);
                            buf[(x + 1, y)]
                                .set_symbol(" ")
                                .set_style(style)
                                .set_skip(true);
                        } else if w == 1 {
                            buf[(x, y)]
                                .set_symbol(raw_sym)
                                .set_style(style)
                                .set_skip(false);
                            buf[(x + 1, y)]
                                .set_symbol(" ")
                                .set_style(style)
                                .set_skip(false);
                        } else {
                            buf[(x, y)].set_symbol(" ").set_style(style).set_skip(false);
                            buf[(x + 1, y)]
                                .set_symbol(" ")
                                .set_style(style)
                                .set_skip(false);
                        }
                        skip_cols = 1;
                    }
                } else {
                    let mut stripped_owned: Option<String> = None;
                    let mut w = Span::raw(raw_sym).width();
                    if w > 1 && raw_sym.contains('\u{fe0f}') {
                        let cleaned: String =
                            raw_sym.chars().filter(|&ch| ch != '\u{fe0f}').collect();
                        w = Span::raw(cleaned.as_str()).width();
                        stripped_owned = Some(cleaned);
                    }
                    let sym = stripped_owned.as_deref().unwrap_or(raw_sym);
                    if w == 0 || w > vt_width || w > remaining {
                        buf[(x, y)].set_symbol(" ").set_style(style).set_skip(false);
                    } else {
                        buf[(x, y)].set_symbol(sym).set_style(style).set_skip(false);
                    }
                }
            }
        }

        if selection_active {
            if let Some(ref sel) = state.pane_selection {
                if sel.pane == SelectionPane::Terminal && sel.matches_thread(display_thread_id) {
                    let (sel_bg, sel_fg) =
                        right_pane_selection_colors(state, FocusedPane::Terminal);
                    apply_selection_highlight(buf, inner, 0, sel, sel_bg, sel_fg);
                }
            }
        }

        if terminal_focused
            && !is_preview
            && snap.scrollback_offset == 0
            && !snap.hide_cursor
            && !snap.exited
            && !state.has_active_modal()
            && !state.transcript_search.editing
        {
            let cursor_x = inner.x + snap.cursor_col.min(inner.width.saturating_sub(1));
            let cursor_y = inner.y + snap.cursor_row.min(inner.height.saturating_sub(1));
            f.set_cursor_position(Position::new(cursor_x, cursor_y));
        }
    } else {
        let msg = if state.terminal_exit_code(display_thread_id).is_some() {
            "Terminal process exited"
        } else {
            "Starting terminal..."
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                msg,
                Style::default().fg(theme.muted),
            ))),
            inner,
        );
    }

    Some(inner)
}

pub(super) fn render_worktree_diff_pane(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    capture_lines: bool,
) -> WorktreeDiffRenderResult {
    let borders = if state.sidebar_hidden {
        Borders::TOP | Borders::BOTTOM
    } else {
        Borders::ALL
    };
    render_worktree_diff_pane_opts(f, area, state, capture_lines, borders, true, None)
}

pub(super) fn render_worktree_diff_pane_opts(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    capture_lines: bool,
    borders: Borders,
    selection_active: bool,
    slot_id: Option<SlotId>,
) -> WorktreeDiffRenderResult {
    if area.width == 0 || area.height == 0 {
        return WorktreeDiffRenderResult {
            scroll_y: 0,
            max_scroll: 0,
            inner_rect: None,
            lines: Arc::new(Vec::new()),
            meta: Arc::new(Vec::new()),
        };
    }
    let theme = &state.theme_palette;
    let selected = state.selected_worktree_entry();
    let (title, right_badge_line, mut raw_lines) = if let Some(entry) = selected {
        let label = worktree_display_label(&entry);
        let right = if entry.dirty_count > 0 {
            let mut spans = vec![Span::styled(
                format!(" *{} modified", entry.dirty_count),
                Style::default()
                    .fg(theme.dirty)
                    .add_modifier(Modifier::BOLD),
            )];
            super::group_pane::push_diff_stat_spans(
                &mut spans,
                " · ",
                entry.added_lines,
                entry.deleted_lines,
                None,
                true,
                theme,
            );
            spans.push(Span::raw(" "));
            Line::from(spans)
        } else {
            Line::from(Span::styled(
                " ✓ clean ".to_string(),
                Style::default()
                    .fg(theme.success)
                    .add_modifier(Modifier::BOLD),
            ))
        };
        let mut lines = vec![
            Line::from(vec![
                Span::styled(" Repo: ", Style::default().fg(theme.muted)),
                Span::styled(
                    entry.repo_name.clone(),
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled("  Path: ", Style::default().fg(theme.muted)),
                Span::styled(entry.path.clone(), Style::default().fg(theme.text)),
            ]),
            Line::from(vec![
                Span::styled(" Attached: ", Style::default().fg(theme.muted)),
                Span::styled(
                    if entry.attached_thread_ids.is_empty() {
                        "none".to_string()
                    } else {
                        entry
                            .attached_thread_ids
                            .iter()
                            .map(|tid| {
                                let raw_title = state
                                    .threads
                                    .iter()
                                    .find(|t| t.id == *tid)
                                    .map(|t| t.title.as_str())
                                    .unwrap_or(tid.as_str());
                                state.display_title_for(tid, raw_title)
                            })
                            .collect::<Vec<_>>()
                            .join(", ")
                    },
                    Style::default().fg(theme.text),
                ),
            ]),
            Line::raw(""),
        ];
        if state.worktree_diff_in_flight.as_deref() == Some(entry.path.as_str())
            && state.worktree_diff_preview.is_empty()
        {
            lines.push(Line::from(Span::styled(
                " Loading git diff preview...",
                Style::default().fg(theme.muted),
            )));
        } else if state.worktree_diff_preview.trim().is_empty() {
            lines.push(Line::from(Span::styled(
                " Clean working tree (no uncommitted changes)",
                Style::default().fg(theme.muted),
            )));
        } else {
            for diff_line in state.worktree_diff_preview.lines() {
                let style = if diff_line.starts_with("diff ")
                    || diff_line.starts_with("index ")
                    || diff_line.starts_with("+++")
                    || diff_line.starts_with("---")
                {
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::BOLD)
                } else if diff_line.starts_with("@@") {
                    Style::default().fg(theme.diff_hunk)
                } else if diff_line.starts_with('+') {
                    Style::default().fg(theme.diff_add)
                } else if diff_line.starts_with('-') {
                    Style::default().fg(theme.diff_del)
                } else {
                    Style::default().fg(theme.text)
                };
                lines.push(Line::from(Span::styled(diff_line.to_string(), style)));
            }
        }
        (format!(" ⎇ Diff · {label} "), right, lines)
    } else {
        (
            " ⎇ Worktree Preview ".to_string(),
            Line::from(Span::styled(
                format!(" {} worktrees ", state.worktrees.len()),
                Style::default()
                    .fg(theme.muted)
                    .add_modifier(Modifier::BOLD),
            )),
            vec![
                Line::raw(""),
                Line::from(Span::styled(
                    " Select a worktree in the sidebar to inspect its uncommitted diff.",
                    Style::default().fg(theme.muted),
                )),
                Line::from(Span::styled(
                    " Press Enter to attach · s for shell · :prune to prune stale worktrees.",
                    Style::default().fg(theme.muted),
                )),
            ],
        )
    };

    let block = rounded_block(theme, false)
        .borders(borders)
        .border_style(right_pane_border_style_for_slot(
            state,
            FocusedPane::Transcript,
            slot_id,
            false,
        ))
        .title(title)
        .title_top(right_badge_line.right_aligned());
    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return WorktreeDiffRenderResult {
            scroll_y: 0,
            max_scroll: 0,
            inner_rect: None,
            lines: Arc::new(Vec::new()),
            meta: Arc::new(Vec::new()),
        };
    }

    let (wrapped, meta) = crate::markdown::wrap_styled_lines_plain_with_meta(
        std::mem::take(&mut raw_lines),
        inner.width as usize,
    );
    let max_scroll = wrapped
        .len()
        .saturating_sub(inner.height as usize)
        .min(u16::MAX as usize) as u16;
    let scroll_y = state.worktree_diff_scroll.min(max_scroll);
    let start = (scroll_y as usize).min(wrapped.len());
    let end = start
        .saturating_add(inner.height as usize)
        .min(wrapped.len());
    let visible_lines = wrapped[start..end].to_vec();
    let cached_lines = if capture_lines {
        Arc::new(wrapped)
    } else {
        Arc::new(Vec::new())
    };
    let cached_meta = if capture_lines {
        Arc::new(meta)
    } else {
        Arc::new(Vec::new())
    };
    f.render_widget(Paragraph::new(visible_lines).scroll((0, 0)), inner);
    if selection_active {
        if let Some(ref sel) = state.pane_selection {
            if sel.pane == SelectionPane::WorktreeDiff {
                let (sel_bg, sel_fg) = right_pane_selection_colors(state, FocusedPane::Transcript);
                apply_selection_highlight(
                    f.buffer_mut(),
                    inner,
                    scroll_y as usize,
                    sel,
                    sel_bg,
                    sel_fg,
                );
            }
        }
    }
    WorktreeDiffRenderResult {
        scroll_y,
        max_scroll,
        inner_rect: Some(inner),
        lines: cached_lines,
        meta: cached_meta,
    }
}

pub(super) fn cached_transcript_wrapped_lines_with_meta(
    state: &AppState,
    display_thread_id: &str,
    inner_width: usize,
    truecolor: bool,
    cache: Option<&mut TranscriptRenderCache>,
) -> (TranscriptCacheKey, Arc<Vec<Line<'static>>>, Arc<Vec<LineMeta>>) {
    let key = compute_transcript_cache_key(
        state,
        display_thread_id,
        inner_width,
        truecolor,
        crate::runner::now_epoch_ms(),
    );
    if let Some(c) = cache {
        if let Some((lines, meta)) = c.get_base(&key) {
            return (key, lines, meta);
        }
        let (lines, meta) =
            build_transcript_wrapped_lines_with_meta(state, display_thread_id, inner_width);
        let (lines_arc, meta_arc) = c.insert_base(key.clone(), lines, meta);
        return (key, lines_arc, meta_arc);
    }
    let (lines, meta) =
        build_transcript_wrapped_lines_with_meta(state, display_thread_id, inner_width);
    (key, Arc::new(lines), Arc::new(meta))
}

/// Builds the pre-wrapped styled transcript lines for `display_thread_id` at `inner_width`.
pub fn build_transcript_wrapped_lines(
    state: &AppState,
    display_thread_id: &str,
    inner_width: usize,
) -> Vec<Line<'static>> {
    build_transcript_wrapped_lines_with_meta(state, display_thread_id, inner_width).0
}

/// Builds the pre-wrapped styled transcript lines and wrap metadata for `display_thread_id`.
pub fn build_transcript_wrapped_lines_with_meta(
    state: &AppState,
    display_thread_id: &str,
    inner_width: usize,
) -> (Vec<Line<'static>>, Vec<LineMeta>) {
    let active_id = state.active_thread_id();
    let display_md: &str = if display_thread_id == active_id {
        &state.active_transcript_md
    } else {
        state
            .thread_transcripts
            .get(display_thread_id)
            .map(String::as_str)
            .unwrap_or("")
    };
    let use_blocks = state.has_synchronized_blocks(display_thread_id, display_md);

    let mut transcript_lines: Vec<WrappableLine> = Vec::new();
    if let Some(meta) = state.thread_meta.get(display_thread_id) {
        if meta.kind != grein_core::ThreadKind::Group {
            if let Some(ref parent_id) = meta.parent_thread_id {
                let parent_is_group = state
                    .thread_meta
                    .get(parent_id)
                    .is_some_and(|pm| pm.kind == grein_core::ThreadKind::Group);
                if !parent_is_group {
                    let parent_title = state
                        .threads
                        .iter()
                        .find(|t| t.id == *parent_id)
                        .map(|t| t.title.as_str())
                        .unwrap_or(parent_id.as_str());
                    let banner = format!(
                        "> ↳ Forked from {parent_title} ({} ancestor turns in LLM context)",
                        meta.inherited_turn_count
                    );
                    transcript_lines.push(WrappableLine::plain(Line::from(Span::styled(
                        banner,
                        Style::default().fg(state.theme_palette.muted),
                    ))));
                    let has_body = if use_blocks {
                        state
                            .thread_blocks
                            .get(display_thread_id)
                            .is_some_and(|b| !b.is_empty())
                    } else {
                        !display_md.trim().is_empty()
                    };
                    if has_body {
                        transcript_lines.push(WrappableLine::plain(Line::raw("")));
                    }
                }
            }
        }
    }

    if use_blocks {
        if let Some(blocks) = state.thread_blocks.get(display_thread_id) {
            transcript_lines.extend(blocks.render_tagged_lines_with_options(
                inner_width,
                &state.theme_palette,
                state.chrome_visibility.show_turn_receipts,
            ));
        }
    } else {
        transcript_lines.extend(
            crate::markdown::render_markdown_tagged_with_width_and_theme(
                display_md,
                inner_width,
                &state.theme_palette,
            ),
        );
    }

    crate::markdown::wrap_tagged_lines_with_meta(transcript_lines, inner_width)
}

pub(super) fn recompute_search_for_render(
    state: &AppState,
    display_thread_id: &str,
    lines: &[Line<'static>],
    inner_height: u16,
) -> Option<TranscriptSearchState> {
    if !state.transcript_search.is_visible() || state.transcript_search.query.is_empty() {
        return None;
    }
    let mut fresh = state.transcript_search.clone();
    let prev_active = state
        .transcript_search
        .current_index
        .and_then(|i| state.transcript_search.matches.get(i))
        .cloned();
    let vp = state.transcript_viewport(display_thread_id);
    let anchor = match fresh.direction {
        SearchDirection::Forward => Some(vp.scroll_offset()),
        SearchDirection::Reverse => {
            let vp_h = inner_height.max(1) as usize;
            Some(
                vp.scroll_offset()
                    .saturating_add(vp_h.saturating_sub(1))
                    .min(lines.len().saturating_sub(1)),
            )
        }
    };
    fresh.recompute_matches(lines, anchor);
    if fresh.matches == state.transcript_search.matches {
        fresh.current_index = state.transcript_search.current_index;
    } else if let Some(prev_m) = prev_active {
        if let Some(pos) = fresh.matches.iter().position(|m| *m == prev_m) {
            fresh.current_index = Some(pos);
        } else if let (Some(old_idx), false) = (
            state.transcript_search.current_index,
            fresh.matches.is_empty(),
        ) {
            fresh.current_index = Some(old_idx.min(fresh.matches.len() - 1));
        }
    }
    Some(fresh)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_agent_transcript_pane(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    display_thread_id: &str,
    is_preview: bool,
    is_pinned: bool,
    pane_focused: bool,
    borders: Borders,
    allow_search: bool,
    selection_active: bool,
    show_footer: bool,
    capture_lines: bool,
    truecolor: bool,
    cache: Option<&mut TranscriptRenderCache>,
) -> TranscriptPaneRenderResult {
    render_agent_transcript_pane_for_slot(
        f,
        area,
        state,
        display_thread_id,
        is_preview,
        is_pinned,
        pane_focused,
        borders,
        allow_search,
        selection_active,
        None,
        show_footer,
        capture_lines,
        truecolor,
        cache,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_agent_transcript_pane_for_slot(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    display_thread_id: &str,
    is_preview: bool,
    is_pinned: bool,
    pane_focused: bool,
    borders: Borders,
    allow_search: bool,
    selection_active: bool,
    slot_id: Option<SlotId>,
    show_footer: bool,
    capture_lines: bool,
    truecolor: bool,
    mut cache: Option<&mut TranscriptRenderCache>,
) -> TranscriptPaneRenderResult {
    if area.width == 0 || area.height == 0 {
        return TranscriptPaneRenderResult {
            inner_rect: None,
            max_scroll: 0,
            scroll_y: 0,
            updated_search: None,
            lines: Arc::new(Vec::new()),
            meta: Arc::new(Vec::new()),
        };
    }

    let theme = &state.theme_palette;
    let transcript_inner_width = if borders.contains(Borders::LEFT | Borders::RIGHT) {
        area.width.saturating_sub(2)
    } else {
        area.width
    };
    let transcript_inner_height = area.height.saturating_sub(2);

    let (base_key, base_lines, base_meta) = cached_transcript_wrapped_lines_with_meta(
        state,
        display_thread_id,
        transcript_inner_width as usize,
        truecolor,
        cache.as_deref_mut(),
    );

    let mut updated_search = None;
    if allow_search && state.transcript_search.is_visible() && !state.transcript_search.query.is_empty()
    {
        let search_already_fresh = cache.as_deref().is_some_and(|c| {
            c.has_fresh_search(
                &base_key,
                &state.transcript_search.query,
                state.transcript_search.direction,
                state.transcript_search.matches.len(),
            )
        });
        if !search_already_fresh {
            updated_search = recompute_search_for_render(
                state,
                display_thread_id,
                &base_lines,
                transcript_inner_height,
            );
            if let Some(ref mut c) = cache {
                let count = updated_search
                    .as_ref()
                    .map_or(state.transcript_search.matches.len(), |s| s.matches.len());
                c.record_search_computed(
                    base_key.clone(),
                    state.transcript_search.query.clone(),
                    state.transcript_search.direction,
                    count,
                );
            }
        }
    }

    let effective_for_hl = updated_search.as_ref().unwrap_or(&state.transcript_search);
    let display_lines: Arc<Vec<Line<'static>>> =
        if allow_search && effective_for_hl.is_visible() && !effective_for_hl.matches.is_empty() {
            let hl_key = SearchHighlightCacheKey {
                base_key,
                editing: effective_for_hl.editing,
                direction: effective_for_hl.direction,
                query: effective_for_hl.query.clone(),
                current_index: effective_for_hl.current_index,
                matches_fp: search_matches_fingerprint(&effective_for_hl.matches),
                matches_len: effective_for_hl.matches.len(),
            };
            if let Some(cached_hl) = cache.as_deref().and_then(|c| c.get_highlighted(&hl_key)) {
                cached_hl
            } else {
                let highlighted = highlight_lines_with_matches(
                    (*base_lines).clone(),
                    &effective_for_hl.matches,
                    effective_for_hl.current_index,
                );
                if let Some(ref mut c) = cache {
                    c.insert_highlighted(hl_key, highlighted)
                } else {
                    Arc::new(highlighted)
                }
            }
        } else {
            Arc::clone(&base_lines)
        };

    let visual_lines = display_lines.len();
    let max_scroll = visual_lines
        .saturating_sub(transcript_inner_height as usize)
        .min(u16::MAX as usize) as u16;
    let vp = state.transcript_viewport(display_thread_id);
    let scroll_y = if vp.auto_scroll() {
        max_scroll as usize
    } else {
        (vp.scroll_offset() as u16).min(max_scroll) as usize
    };

    let title = format_agent_pane_title_with_pin(state, display_thread_id, is_preview, is_pinned);
    let transcript_border_style = right_pane_border_style_for_slot(
        state,
        FocusedPane::Transcript,
        slot_id,
        pane_focused,
    );
    let mut block = Block::default()
        .title(title)
        .borders(borders)
        .border_type(BorderType::Rounded)
        .border_style(transcript_border_style);
    if show_footer {
        if let Some(footer_line) = super::pane_telemetry::format_agent_footer_line(
            state,
            display_thread_id,
            area.width,
            theme,
        ) {
            block = block.title_bottom(footer_line.right_aligned());
        }
    }
    let mut block_style = Style::default();
    let mut has_block_style = false;
    if theme.panel_bg != Color::Reset {
        block_style = block_style.bg(theme.panel_bg);
        has_block_style = true;
    }
    if theme.text != Color::Reset {
        block_style = block_style.fg(theme.text);
        has_block_style = true;
    }
    if has_block_style {
        block = block.style(block_style);
    }

    let inner = block.inner(area);
    let inner_rect = (inner.width > 0 && inner.height > 0).then_some(inner);
    let start = scroll_y.min(display_lines.len());
    let end = start
        .saturating_add(inner.height as usize)
        .min(display_lines.len());
    let visible_lines: Vec<Line<'static>> = display_lines[start..end].to_vec();
    let lines = if capture_lines {
        display_lines
    } else {
        Arc::new(Vec::new())
    };
    let meta = if capture_lines {
        base_meta
    } else {
        Arc::new(Vec::new())
    };

    f.render_widget(Paragraph::new(visible_lines).block(block).scroll((0, 0)), area);
    if selection_active {
        if let Some(inner) = inner_rect {
            if let Some(ref sel) = state.pane_selection {
                if sel.pane == SelectionPane::Transcript && sel.matches_thread(display_thread_id) {
                    let (sel_bg, sel_fg) =
                        right_pane_selection_colors(state, FocusedPane::Transcript);
                    apply_selection_highlight(f.buffer_mut(), inner, scroll_y, sel, sel_bg, sel_fg);
                }
            }
        }
    }

    TranscriptPaneRenderResult {
        inner_rect,
        max_scroll,
        scroll_y,
        updated_search,
        lines,
        meta,
    }
}
