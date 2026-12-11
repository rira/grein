use std::sync::Arc;

use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Borders, Paragraph, Wrap};
use ratatui::Frame;

use crate::app::{AppState, FocusedPane, SidebarView, TranscriptRenderCache};
use crate::markdown::LineMeta;
use crate::search::TranscriptSearchState;
use crate::split::{SlotId, SplitPaneHit, SplitPaneKind};
use crate::theme::ThemePalette;

use super::checklist::{plan_strip_height, render_plan_strip_with_theme};
use super::composer::{
    composer_text_width, layout_composer_visual_rows_styled, render_composer_pane,
};
use super::group_pane::{render_group_pane_with_borders, GroupPaneOptions};
use super::layout::rounded_block;
use super::panes::{
    render_agent_transcript_pane_for_slot, render_terminal_pane_opts_with_color_support,
    render_worktree_diff_pane_opts,
};

pub(super) struct SplitRenderOutput {
    pub(super) rendered_panes: Vec<SplitPaneHit>,
    pub(super) terminal_sizes: Vec<(String, u16, u16)>,
    pub(super) agent_max_scrolls: Vec<(String, usize)>,
    pub(super) primary_thread_id: String,
    pub(super) primary_max_scroll: usize,
    pub(super) primary_transcript_inner_height: u16,
    pub(super) primary_scroll_y: usize,
    pub(super) primary_lines: Arc<Vec<Line<'static>>>,
    pub(super) primary_meta: Arc<Vec<LineMeta>>,
    pub(super) composer_scroll_y: u16,
    pub(super) composer_inner_width: u16,
    pub(super) composer_inner: Option<Rect>,
    pub(super) right_inner_fallback: Option<Rect>,
    pub(super) worktree_diff_scroll: usize,
    pub(super) worktree_diff_max_scroll: usize,
    pub(super) updated_search: Option<TranscriptSearchState>,
}

fn render_empty_stage_pane(
    f: &mut Frame,
    area: Rect,
    theme: &ThemePalette,
    pane_focused: bool,
) -> Option<Rect> {
    if area.width == 0 || area.height == 0 {
        return None;
    }
    let title_style = if pane_focused {
        Style::default()
            .fg(theme.text)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.muted)
    };
    let block = rounded_block(theme, pane_focused).title(Line::from(Span::styled(
        " Stage ",
        title_style,
    )));
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return None;
    }

    let msg = "Select an unpinned agent or shell in ᛇ Grein for the Active Stage";
    let top_pad = inner.height.saturating_sub(2) / 2;
    let text_area = Rect::new(
        inner.x,
        inner.y + top_pad,
        inner.width,
        inner.height.saturating_sub(top_pad),
    );
    f.render_widget(
        Paragraph::new(Line::styled(msg, Style::default().fg(theme.muted)))
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: false }),
        text_area,
    );
    Some(inner)
}

fn effective_focused_slot(state: &AppState, tree_focused: bool) -> Option<SlotId> {
    if tree_focused {
        return None;
    }
    let active_id = state.active_thread_id();
    if state.split.focused_thread_id() == Some(active_id) {
        Some(state.split.focused_pane)
    } else {
        state
            .split
            .slot_for_thread(active_id)
            .or(Some(state.split.focused_pane))
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_split_workspace(
    f: &mut Frame,
    main_area: Rect,
    state: &AppState,
    theme: &ThemePalette,
    tree_focused: bool,
    showing_worktrees_diff: bool,
    preview: Option<(&str, &str)>,
    capture_lines: bool,
    truecolor: bool,
    home_dir: Option<&str>,
    initial_cwd: Option<&str>,
    mut cache: Option<&mut TranscriptRenderCache>,
) -> SplitRenderOutput {
    let active_id = state.active_thread_id();
    let focused_slot = effective_focused_slot(state, tree_focused);
    let search_target_id = if tree_focused && !state.ui_prefs.sidebar_hidden && state.worktree_panel.sidebar_view == SidebarView::Grein {
        preview.map(|(id, _)| id).unwrap_or(active_id)
    } else {
        active_id
    };

    let slots = state.split.compute_split_rects(main_area);
    let mut rendered_panes = Vec::with_capacity(slots.len());
    let mut terminal_sizes = Vec::new();
    let mut agent_max_scrolls = Vec::new();
    let mut primary_thread_id = active_id.to_string();
    let mut primary_max_scroll = 0usize;
    let mut primary_transcript_inner_height = 0u16;
    let mut primary_scroll_y = 0usize;
    let mut primary_lines = Arc::new(Vec::new());
    let mut primary_meta = Arc::new(Vec::new());
    let mut composer_scroll_y = state.composer.composer_scroll_y;
    let mut composer_inner_width = 0u16;
    let mut composer_inner = None;
    let mut right_inner_fallback = None;
    let mut worktree_diff_scroll = state.worktree_panel.worktree_diff_scroll;
    let mut worktree_diff_max_scroll = state.worktree_panel.worktree_diff_max_scroll;
    let mut updated_search = None;

    for slot in slots {
        let pane_focused = focused_slot == Some(slot.slot_id);
        let is_stage = !slot.is_pinned;
        let selection_active =
            state.interaction.pane_selection.is_some() && state.split.selection_slot == Some(slot.slot_id);

        if is_stage && showing_worktrees_diff {
            let diff_res = render_worktree_diff_pane_opts(
                f,
                slot.rect,
                state,
                theme,
                capture_lines,
                Borders::ALL,
                selection_active,
                Some(slot.slot_id),
                home_dir,
            );
            worktree_diff_scroll = diff_res.scroll_y;
            worktree_diff_max_scroll = diff_res.max_scroll;
            if right_inner_fallback.is_none() {
                right_inner_fallback = diff_res.inner_rect;
            }
            rendered_panes.push(SplitPaneHit {
                slot_id: slot.slot_id,
                outer_rect: slot.rect,
                content_inner: diff_res.inner_rect,
                composer_inner: None,
                thread_id: None,
                kind: SplitPaneKind::WorktreeDiff,
                is_pinned: false,
                is_focused: pane_focused,
                is_preview: false,
                scroll_y: diff_res.scroll_y,
                rendered_lines: diff_res.lines,
                rendered_meta: diff_res.meta,
            });
            continue;
        }

        let (effective_tid, is_preview) = if is_stage {
            if let Some((prev_id, _)) = preview {
                (Some(prev_id), true)
            } else {
                (slot.thread_id.as_deref(), false)
            }
        } else {
            (slot.thread_id.as_deref(), false)
        };

        let Some(tid) = effective_tid else {
            let inner = render_empty_stage_pane(f, slot.rect, theme, pane_focused);
            if pane_focused && right_inner_fallback.is_none() {
                right_inner_fallback = inner;
            }
            rendered_panes.push(SplitPaneHit {
                slot_id: slot.slot_id,
                outer_rect: slot.rect,
                content_inner: inner,
                composer_inner: None,
                thread_id: None,
                kind: SplitPaneKind::EmptyStage,
                is_pinned: false,
                is_focused: pane_focused,
                is_preview: false,
                scroll_y: 0,
                rendered_lines: Arc::new(Vec::new()),
                rendered_meta: Arc::new(Vec::new()),
            });
            continue;
        };

        if state.is_group_thread(tid) {
            let g_res = render_group_pane_with_borders(
                f,
                slot.rect,
                state,
                theme,
                GroupPaneOptions {
                    group_id: tid,
                    is_preview,
                    focused: pane_focused,
                    borders: Borders::ALL,
                    slot_badge: Some(slot.label.as_str()),
                    home_dir,
                },
            );
            agent_max_scrolls.push((tid.to_string(), g_res.max_scroll));
            if pane_focused || tid == active_id || right_inner_fallback.is_none() {
                if pane_focused || tid == active_id {
                    primary_thread_id = tid.to_string();
                    primary_max_scroll = g_res.max_scroll;
                    primary_transcript_inner_height = slot.rect.height.saturating_sub(2);
                    primary_scroll_y = g_res.scroll_y;
                }
                right_inner_fallback = g_res.inner_rect;
            }
            rendered_panes.push(SplitPaneHit {
                slot_id: slot.slot_id,
                outer_rect: slot.rect,
                content_inner: g_res.inner_rect,
                composer_inner: None,
                thread_id: Some(tid.to_string()),
                kind: SplitPaneKind::Group,
                is_pinned: slot.is_pinned,
                is_focused: pane_focused,
                is_preview,
                scroll_y: g_res.scroll_y,
                rendered_lines: Arc::new(Vec::new()),
                rendered_meta: Arc::new(Vec::new()),
            });
            continue;
        }

        if state.is_terminal_thread(tid) {
            let terminal_focused = pane_focused && !tree_focused;
            let inner = render_terminal_pane_opts_with_color_support(
                f,
                slot.rect,
                state,
                theme,
                tid,
                is_preview,
                terminal_focused,
                Borders::ALL,
                slot.is_pinned,
                selection_active,
                Some(slot.slot_id),
                Some(slot.label.as_str()),
                truecolor,
                home_dir,
            );
            if !is_preview {
                if let Some(r) = inner {
                    terminal_sizes.push((tid.to_string(), r.height, r.width));
                }
            }
            if pane_focused || right_inner_fallback.is_none() {
                right_inner_fallback = inner;
            }
            rendered_panes.push(SplitPaneHit {
                slot_id: slot.slot_id,
                outer_rect: slot.rect,
                content_inner: inner,
                composer_inner: None,
                thread_id: Some(tid.to_string()),
                kind: SplitPaneKind::Terminal,
                is_pinned: slot.is_pinned,
                is_focused: pane_focused,
                is_preview,
                scroll_y: 0,
                rendered_lines: Arc::new(Vec::new()),
                rendered_meta: Arc::new(Vec::new()),
            });
            continue;
        }

        let owns_composer = !is_preview
            && (pane_focused
                || (tree_focused
                    && tid == active_id
                    && !state.active_is_terminal()
                    && !state.active_is_group()));

        let (transcript_area, plan_area, composer_area, composer_layout_opt) =
            if owns_composer && slot.rect.height >= 6 {
                let text_w = composer_text_width(slot.rect.width);
                composer_inner_width = text_w;
                let comp_layout = layout_composer_visual_rows_styled(
                    &state.composer.input_buffer,
                    state.composer.cursor_position,
                    Some(text_w as usize),
                    Some(theme),
                );
                let chip_rows = u16::from(!state.composer.pending_attachments.is_empty());
                let vlines = comp_layout.lines.len().max(1) as u16;
                let desired_comp_h = (vlines + chip_rows + 2).clamp(3, 10);
                let min_transcript = 3u16.min(slot.rect.height);
                let avail_below = slot.rect.height.saturating_sub(min_transcript);
                let comp_h = desired_comp_h.min(avail_below);
                let plan_rows = if tid == active_id {
                    plan_strip_height(state, false).min(avail_below.saturating_sub(comp_h))
                } else {
                    0
                };
                let transcript_h = slot.rect.height.saturating_sub(comp_h + plan_rows);
                let t_rect = Rect::new(slot.rect.x, slot.rect.y, slot.rect.width, transcript_h);
                let p_rect = (plan_rows > 0).then(|| {
                    Rect::new(
                        slot.rect.x,
                        slot.rect.y + transcript_h,
                        slot.rect.width,
                        plan_rows,
                    )
                });
                let c_rect = (comp_h > 0).then(|| {
                    Rect::new(
                        slot.rect.x,
                        slot.rect.y + transcript_h + plan_rows,
                        slot.rect.width,
                        comp_h,
                    )
                });
                (t_rect, p_rect, c_rect, Some(comp_layout))
            } else {
                (slot.rect, None, None, None)
            };

        let allow_search = !is_preview && tid == search_target_id;
        let show_transcript_footer = composer_area.is_none();
        let t_res = render_agent_transcript_pane_for_slot(
            f,
            transcript_area,
            state,
            theme,
            tid,
            is_preview,
            slot.is_pinned,
            pane_focused,
            Borders::ALL,
            allow_search,
            selection_active,
            Some(slot.slot_id),
            Some(slot.label.as_str()),
            show_transcript_footer,
            capture_lines,
            truecolor,
            home_dir,
            initial_cwd,
            cache.as_deref_mut(),
        );
        agent_max_scrolls.push((tid.to_string(), t_res.max_scroll));
        if t_res.updated_search.is_some() {
            updated_search = t_res.updated_search;
        }

        if let Some(p_area) = plan_area {
            render_plan_strip_with_theme(f, p_area, state, theme);
        }

        let slot_composer_inner = if let (Some(c_area), Some(c_layout)) =
            (composer_area, composer_layout_opt)
        {
            let composer_focused = pane_focused && !tree_focused && state.focused_pane() == FocusedPane::Composer;
            let (c_scroll, c_inner) = render_composer_pane(
                f,
                c_area,
                state,
                theme,
                tid,
                composer_focused,
                c_layout,
            );
            composer_scroll_y = c_scroll;
            composer_inner = c_inner;
            c_inner
        } else {
            None
        };

        if pane_focused || tid == active_id || right_inner_fallback.is_none() {
            primary_thread_id = tid.to_string();
            primary_max_scroll = t_res.max_scroll;
            primary_transcript_inner_height = transcript_area.height.saturating_sub(2);
            primary_scroll_y = t_res.scroll_y;
            primary_lines = Arc::clone(&t_res.lines);
            primary_meta = Arc::clone(&t_res.meta);
            right_inner_fallback = t_res.inner_rect;
        }

        rendered_panes.push(SplitPaneHit {
            slot_id: slot.slot_id,
            outer_rect: slot.rect,
            content_inner: t_res.inner_rect,
            composer_inner: slot_composer_inner,
            thread_id: Some(tid.to_string()),
            kind: SplitPaneKind::Agent,
            is_pinned: slot.is_pinned,
            is_focused: pane_focused,
            is_preview,
            scroll_y: t_res.scroll_y,
            rendered_lines: t_res.lines,
            rendered_meta: t_res.meta,
        });
    }

    SplitRenderOutput {
        rendered_panes,
        terminal_sizes,
        agent_max_scrolls,
        primary_thread_id,
        primary_max_scroll,
        primary_transcript_inner_height,
        primary_scroll_y,
        primary_lines,
        primary_meta,
        composer_scroll_y,
        composer_inner_width,
        composer_inner,
        right_inner_fallback,
        worktree_diff_scroll,
        worktree_diff_max_scroll,
        updated_search,
    }
}
