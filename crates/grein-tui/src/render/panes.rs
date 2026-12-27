use std::sync::Arc;

use crate::app::render_cache::compute_transcript_cache_keys_with_theme;
use crate::app::{
    search_matches_fingerprint, worktree_display_label, AppState, FocusedPane, TranscriptCacheKey,
    TranscriptRenderCache,
};
use crate::markdown::{LineMeta, WrappableLine};
use crate::search::{highlight_lines_with_matches_themed, SearchDirection, TranscriptSearchState};
use crate::selection::{apply_selection_highlight, SelectionPane};
use crate::split::SlotId;
use crate::terminal::ScreenLinkRun;
use crate::theme::ThemePalette;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Borders, Paragraph};
use ratatui::Frame;

use super::group_pane::format_agent_pane_title_with_badge;
use super::layout::{
    right_pane_border_style_for_slot, right_pane_selection_colors, rounded_block,
    rounded_block_styled, theme_text_style,
};

pub(super) struct TranscriptPaneRenderResult {
    pub(super) inner_rect: Option<Rect>,
    pub(super) max_scroll: usize,
    pub(super) scroll_y: usize,
    pub(super) updated_search: Option<TranscriptSearchState>,
    pub(super) lines: Arc<Vec<Line<'static>>>,
    pub(super) meta: Arc<Vec<LineMeta>>,
    pub(super) link_runs: Vec<ScreenLinkRun>,
}

pub(super) struct WorktreeDiffRenderResult {
    pub(super) scroll_y: usize,
    pub(super) max_scroll: usize,
    pub(super) inner_rect: Option<Rect>,
    pub(super) lines: Arc<Vec<Line<'static>>>,
    pub(super) meta: Arc<Vec<LineMeta>>,
}

pub(super) use super::terminal_pane::{
    render_terminal_pane_opts_with_color_support, render_terminal_pane_with_color_support,
};

pub(super) fn render_worktree_diff_pane(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &ThemePalette,
    capture_lines: bool,
    home_dir: Option<&str>,
) -> WorktreeDiffRenderResult {
    let borders = if state.ui_prefs.sidebar_hidden {
        Borders::TOP | Borders::BOTTOM
    } else {
        Borders::ALL
    };
    render_worktree_diff_pane_opts(
        f,
        area,
        state,
        theme,
        capture_lines,
        borders,
        true,
        None,
        home_dir,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_worktree_diff_pane_opts(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &ThemePalette,
    capture_lines: bool,
    borders: Borders,
    selection_active: bool,
    slot_id: Option<SlotId>,
    home_dir: Option<&str>,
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
                Span::styled(entry.path.clone(), theme_text_style(theme)),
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
                                    .thread_store
                                    .threads
                                    .iter()
                                    .find(|t| t.id == *tid)
                                    .map(|t| t.title.as_str())
                                    .unwrap_or(tid.as_str());
                                state.display_title_for_with_home(tid, raw_title, home_dir)
                            })
                            .collect::<Vec<_>>()
                            .join(", ")
                    },
                    theme_text_style(theme),
                ),
            ]),
            Line::raw(""),
        ];
        if state.worktree_panel.worktree_diff_in_flight.as_deref() == Some(entry.path.as_str())
            && state.worktree_panel.worktree_diff_preview.is_empty()
        {
            lines.push(Line::from(Span::styled(
                " Loading git diff preview...",
                Style::default().fg(theme.muted),
            )));
        } else if state.worktree_panel.worktree_diff_preview.trim().is_empty() {
            lines.push(Line::from(Span::styled(
                " Clean working tree (no uncommitted changes)",
                Style::default().fg(theme.muted),
            )));
        } else {
            for diff_line in state.worktree_panel.worktree_diff_preview.lines() {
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
                    theme_text_style(theme)
                };
                lines.push(Line::from(Span::styled(diff_line.to_string(), style)));
            }
        }
        (format!(" ⎇ Diff · {label} "), right, lines)
    } else {
        (
            " ⎇ Worktree Preview ".to_string(),
            Line::from(Span::styled(
                format!(" {} worktrees ", state.worktree_panel.worktrees.len()),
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
            theme,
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
    let max_scroll = wrapped.len().saturating_sub(inner.height as usize);
    let scroll_y = state.worktree_panel.worktree_diff_scroll.min(max_scroll);
    let start = scroll_y.min(wrapped.len());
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
        if let Some(ref sel) = state.interaction.pane_selection {
            if sel.pane == SelectionPane::WorktreeDiff {
                let (sel_bg, sel_fg) =
                    right_pane_selection_colors(state, theme, FocusedPane::Transcript);
                apply_selection_highlight(f.buffer_mut(), inner, scroll_y, sel, sel_bg, sel_fg);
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

fn resolve_display_md<'a>(state: &'a AppState, display_thread_id: &str) -> &'a str {
    if display_thread_id == state.active_thread_id() {
        &state.thread_store.active_transcript_md
    } else {
        state
            .thread_store
            .thread_transcripts
            .get(display_thread_id)
            .map(String::as_str)
            .unwrap_or("")
    }
}

fn build_fork_banner_lines(
    state: &AppState,
    theme: &ThemePalette,
    display_thread_id: &str,
    use_blocks: bool,
    display_md: &str,
) -> Vec<WrappableLine> {
    let mut lines = Vec::new();
    if let Some(meta) = state.thread_store.thread_meta.get(display_thread_id) {
        if meta.kind != grein_core::ThreadKind::Group {
            if let Some(ref parent_id) = meta.parent_thread_id {
                let parent_is_group = state
                    .thread_store
                    .thread_meta
                    .get(parent_id)
                    .is_some_and(|pm| pm.kind == grein_core::ThreadKind::Group);
                if !parent_is_group {
                    let parent_title = state
                        .thread_store
                        .threads
                        .iter()
                        .find(|t| t.id == *parent_id)
                        .map(|t| t.title.as_str())
                        .unwrap_or(parent_id.as_str());
                    let banner = format!(
                        "> ↳ Forked from {parent_title} ({} ancestor turns in LLM context)",
                        meta.inherited_turn_count
                    );
                    lines.push(WrappableLine::plain(Line::from(Span::styled(
                        banner,
                        Style::default().fg(theme.muted),
                    ))));
                    let has_body = if use_blocks {
                        state
                            .thread_store
                            .thread_blocks
                            .get(display_thread_id)
                            .is_some_and(|b| !b.is_empty())
                    } else {
                        !display_md.trim().is_empty()
                    };
                    if has_body {
                        lines.push(WrappableLine::plain(Line::raw("")));
                    }
                }
            }
        }
    }
    lines
}

pub(super) fn cached_transcript_wrapped_lines_with_meta(
    state: &AppState,
    theme: &ThemePalette,
    display_thread_id: &str,
    inner_width: usize,
    truecolor: bool,
    cache: Option<&mut TranscriptRenderCache>,
) -> (
    TranscriptCacheKey,
    Arc<Vec<Line<'static>>>,
    Arc<Vec<LineMeta>>,
) {
    let (key, prefix_key, use_blocks) = compute_transcript_cache_keys_with_theme(
        state,
        theme,
        display_thread_id,
        inner_width,
        truecolor,
        crate::status::now_epoch_ms(),
    );
    if let Some(c) = cache {
        if let Some((lines, meta)) = c.get_base(&key) {
            return (key, lines, meta);
        }
        if let (Some(pk), true) = (prefix_key, use_blocks) {
            if let Some(blocks) = state.thread_store.thread_blocks.get(display_thread_id) {
                let show_receipts = state.ui_prefs.chrome_visibility.show_turn_receipts;
                let split = pk.prefix_block_count;
                if blocks.blocks.len() == split + 1 {
                    let (prefix_lines, prefix_meta) = if let Some(hit) = c.get_prefix(&pk) {
                        hit
                    } else {
                        let display_md = resolve_display_md(state, display_thread_id);
                        let mut prefix_tagged = build_fork_banner_lines(
                            state,
                            theme,
                            display_thread_id,
                            true,
                            display_md,
                        );
                        prefix_tagged.extend(
                            crate::transcript::ThreadTranscript::render_tagged_slice_with_options(
                                &blocks.blocks[..split],
                                inner_width,
                                theme,
                                show_receipts,
                            ),
                        );
                        let (pl, pm) = crate::markdown::wrap_tagged_lines_with_meta(
                            prefix_tagged,
                            inner_width,
                        );
                        (Arc::new(pl), Arc::new(pm))
                    };
                    let tail_tagged =
                        crate::transcript::ThreadTranscript::render_tagged_slice_with_options(
                            &blocks.blocks[split..],
                            inner_width,
                            theme,
                            show_receipts,
                        );
                    let (tail_lines, tail_meta) =
                        crate::markdown::wrap_tagged_lines_with_meta(tail_tagged, inner_width);
                    let insert_blank = !tail_lines.is_empty()
                        && crate::transcript::ThreadTranscript::tail_needs_leading_blank(
                            &blocks.blocks[..split],
                            &blocks.blocks[split],
                            show_receipts,
                        );
                    let sep = usize::from(insert_blank);
                    let mut combined_lines =
                        Vec::with_capacity(prefix_lines.len() + sep + tail_lines.len());
                    combined_lines.extend(prefix_lines.iter().cloned());
                    if insert_blank {
                        combined_lines.push(Line::raw(""));
                    }
                    combined_lines.extend(tail_lines);

                    let mut combined_meta =
                        Vec::with_capacity(prefix_meta.len() + sep + tail_meta.len());
                    combined_meta.extend(prefix_meta.iter().cloned());
                    if insert_blank {
                        combined_meta.push(LineMeta::default());
                    }
                    combined_meta.extend(tail_meta);

                    let (lines_arc, meta_arc) = c.insert_base_with_prefix(
                        key.clone(),
                        combined_lines,
                        combined_meta,
                        Some((pk, prefix_lines, prefix_meta)),
                    );
                    return (key, lines_arc, meta_arc);
                }
            }
        }
        let (lines, meta) = build_transcript_wrapped_lines_with_meta_theme_and_sync(
            state,
            theme,
            display_thread_id,
            inner_width,
            use_blocks,
        );
        let (lines_arc, meta_arc) = c.insert_base(key.clone(), lines, meta);
        return (key, lines_arc, meta_arc);
    }
    let (lines, meta) = build_transcript_wrapped_lines_with_meta_theme_and_sync(
        state,
        theme,
        display_thread_id,
        inner_width,
        use_blocks,
    );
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
    build_transcript_wrapped_lines_with_meta_theme(
        state,
        &state.ui_prefs.theme_palette,
        display_thread_id,
        inner_width,
    )
}

pub(super) fn build_transcript_wrapped_lines_with_meta_theme(
    state: &AppState,
    theme: &ThemePalette,
    display_thread_id: &str,
    inner_width: usize,
) -> (Vec<Line<'static>>, Vec<LineMeta>) {
    let display_md = resolve_display_md(state, display_thread_id);
    let use_blocks = state.has_synchronized_blocks(display_thread_id, display_md);
    build_transcript_wrapped_lines_with_meta_theme_and_sync(
        state,
        theme,
        display_thread_id,
        inner_width,
        use_blocks,
    )
}

fn build_transcript_wrapped_lines_with_meta_theme_and_sync(
    state: &AppState,
    theme: &ThemePalette,
    display_thread_id: &str,
    inner_width: usize,
    use_blocks: bool,
) -> (Vec<Line<'static>>, Vec<LineMeta>) {
    let display_md = resolve_display_md(state, display_thread_id);
    let mut transcript_lines =
        build_fork_banner_lines(state, theme, display_thread_id, use_blocks, display_md);

    if use_blocks {
        if let Some(blocks) = state.thread_store.thread_blocks.get(display_thread_id) {
            transcript_lines.extend(blocks.render_tagged_lines_with_options(
                inner_width,
                theme,
                state.ui_prefs.chrome_visibility.show_turn_receipts,
            ));
        }
    } else {
        transcript_lines.extend(
            crate::markdown::render_markdown_tagged_with_width_and_theme(
                display_md,
                inner_width,
                theme,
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
    if !state.interaction.transcript_search.is_visible()
        || state.interaction.transcript_search.query.is_empty()
    {
        return None;
    }
    let mut fresh = state.interaction.transcript_search.clone();
    let prev_active = state
        .interaction
        .transcript_search
        .current_index
        .and_then(|i| state.interaction.transcript_search.matches.get(i))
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
    if fresh.matches == state.interaction.transcript_search.matches {
        fresh.current_index = state.interaction.transcript_search.current_index;
    } else if let Some(prev_m) = prev_active {
        if let Some(pos) = fresh.matches.iter().position(|m| *m == prev_m) {
            fresh.current_index = Some(pos);
        } else if let (Some(old_idx), false) = (
            state.interaction.transcript_search.current_index,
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
    theme: &ThemePalette,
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
    home_dir: Option<&str>,
    initial_cwd: Option<&str>,
    cache: Option<&mut TranscriptRenderCache>,
) -> TranscriptPaneRenderResult {
    render_agent_transcript_pane_for_slot(
        f,
        area,
        state,
        theme,
        display_thread_id,
        is_preview,
        is_pinned,
        pane_focused,
        borders,
        allow_search,
        selection_active,
        None,
        None,
        show_footer,
        capture_lines,
        truecolor,
        home_dir,
        initial_cwd,
        cache,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_agent_transcript_pane_for_slot(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &ThemePalette,
    display_thread_id: &str,
    is_preview: bool,
    is_pinned: bool,
    pane_focused: bool,
    borders: Borders,
    allow_search: bool,
    selection_active: bool,
    slot_id: Option<SlotId>,
    slot_badge: Option<&str>,
    show_footer: bool,
    capture_lines: bool,
    truecolor: bool,
    home_dir: Option<&str>,
    initial_cwd: Option<&str>,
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
            link_runs: Vec::new(),
        };
    }

    let transcript_inner_width = if borders.contains(Borders::LEFT | Borders::RIGHT) {
        area.width.saturating_sub(2)
    } else {
        area.width
    };
    let transcript_inner_height = area.height.saturating_sub(2);

    let (base_key, base_lines, base_meta) = cached_transcript_wrapped_lines_with_meta(
        state,
        theme,
        display_thread_id,
        transcript_inner_width as usize,
        truecolor,
        cache.as_deref_mut(),
    );

    let mut updated_search = None;
    if allow_search
        && state.interaction.transcript_search.is_visible()
        && !state.interaction.transcript_search.query.is_empty()
    {
        let current_matches_fp =
            search_matches_fingerprint(&state.interaction.transcript_search.matches);
        let search_already_fresh = cache.as_deref().is_some_and(|c| {
            c.has_fresh_search(
                &base_key,
                &state.interaction.transcript_search.query,
                state.interaction.transcript_search.direction,
                current_matches_fp,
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
                let matches_fp = updated_search.as_ref().map_or(current_matches_fp, |s| {
                    search_matches_fingerprint(&s.matches)
                });
                c.record_search_computed(
                    base_key.clone(),
                    state.interaction.transcript_search.query.clone(),
                    state.interaction.transcript_search.direction,
                    matches_fp,
                );
            }
        }
    }

    let visual_lines = base_lines.len();
    let max_scroll = visual_lines.saturating_sub(transcript_inner_height as usize);
    let vp = state.transcript_viewport(display_thread_id);
    let scroll_y = if vp.auto_scroll() {
        max_scroll
    } else {
        vp.scroll_offset().min(max_scroll)
    };

    let title = format_agent_pane_title_with_badge(
        state,
        theme,
        display_thread_id,
        is_preview,
        is_pinned,
        slot_badge,
        home_dir,
        initial_cwd,
    );
    let transcript_border_style = right_pane_border_style_for_slot(
        state,
        theme,
        FocusedPane::Transcript,
        slot_id,
        pane_focused,
    );
    let mut block = rounded_block_styled(theme, borders, transcript_border_style).title(title);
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

    let inner = block.inner(area);
    let inner_rect = (inner.width > 0 && inner.height > 0).then_some(inner);
    let start = scroll_y.min(base_lines.len());
    let end = start
        .saturating_add(inner.height as usize)
        .min(base_lines.len());
    let effective_for_hl = updated_search
        .as_ref()
        .unwrap_or(&state.interaction.transcript_search);
    let mut visible_lines: Vec<Line<'static>> = if base_lines.is_empty()
        && inner.width >= 16
        && inner.height >= 2
    {
        let manage = state
            .ui_prefs
            .keymap
            .display_for(crate::keymap::BindableAction::EnterManageMode);
        let palette = state
            .ui_prefs
            .keymap
            .display_for(crate::keymap::BindableAction::CommandPalette);
        let switch = state
            .ui_prefs
            .keymap
            .display_for(crate::keymap::BindableAction::QuickSwitch);
        let muted = Style::default().fg(theme.muted);
        let mut hints = vec![Line::default()];
        hints.push(Line::from(Span::styled(
            "  Ready — type a prompt, @ for repo files, or !cmd for shell",
            muted,
        )));
        hints.push(Line::from(Span::styled(
            format!("  [{manage}] sidebar · [{palette}] palette · [{switch}] switch · /:help"),
            muted,
        )));
        hints
    } else if allow_search && effective_for_hl.is_visible() && !effective_for_hl.matches.is_empty()
    {
        let mut visible_matches = Vec::new();
        let mut visible_current = None;
        for (idx, m) in effective_for_hl.matches.iter().enumerate() {
            if m.line_index >= start && m.line_index < end {
                if effective_for_hl.current_index == Some(idx) {
                    visible_current = Some(visible_matches.len());
                }
                visible_matches.push(crate::search::SearchMatch {
                    line_index: m.line_index - start,
                    byte_start: m.byte_start,
                    byte_end: m.byte_end,
                });
            }
        }
        highlight_lines_with_matches_themed(
            base_lines[start..end].to_vec(),
            &visible_matches,
            visible_current,
            theme,
        )
    } else {
        base_lines[start..end].to_vec()
    };
    if state.ui_prefs.stream_style == crate::app::StreamStyle::Retro
        && !base_lines.is_empty()
        && end == base_lines.len()
        && (state
            .thread_store
            .streaming_assistant_threads
            .contains(display_thread_id)
            || state
                .ui_prefs
                .stream_reveal
                .has_pending_for(display_thread_id))
        && (state.tick_count / 6).is_multiple_of(2)
    {
        let cursor_span = Span::styled("█", Style::default().fg(theme.accent));
        if let Some(last) = visible_lines.last_mut() {
            last.spans.push(cursor_span);
        }
    }
    let link_runs = match (state.interaction.screen_link_overlay.as_ref(), inner_rect) {
        (Some(_), Some(rect)) => {
            super::screen_links::collect_screen_link_runs_from_meta(rect, scroll_y, &base_meta)
        }
        _ => Vec::new(),
    };
    let lines = if capture_lines {
        base_lines
    } else {
        Arc::new(Vec::new())
    };
    let meta = if capture_lines {
        base_meta
    } else {
        Arc::new(Vec::new())
    };

    f.render_widget(
        Paragraph::new(visible_lines).block(block).scroll((0, 0)),
        area,
    );
    if selection_active {
        if let Some(inner) = inner_rect {
            if let Some(ref sel) = state.interaction.pane_selection {
                if sel.pane == SelectionPane::Transcript && sel.matches_thread(display_thread_id) {
                    let (sel_bg, sel_fg) =
                        right_pane_selection_colors(state, theme, FocusedPane::Transcript);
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
        link_runs,
    }
}
