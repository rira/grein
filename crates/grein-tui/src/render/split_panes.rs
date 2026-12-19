use std::collections::HashSet;
use std::sync::Arc;

use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Borders, Paragraph, Wrap};
use ratatui::Frame;

use crate::app::tower_rows::TowerHitRow;
use crate::app::{AppState, FocusedPane, RaceHitRow, SidebarView, TranscriptRenderCache};
use crate::engine_port::SubagentStatus;
use crate::layout::subagent_strip_height;
use crate::markdown::LineMeta;
use crate::search::TranscriptSearchState;
use crate::split::{SlotId, SplitPaneHit, SplitPaneKind};
use crate::stage_views::StageViewId;
use crate::terminal::ScreenLinkRun;
use crate::theme::ThemePalette;

use super::checklist::{plan_strip_height, render_plan_strip_with_theme};
use super::queued_strip::{
    queued_strip_height, render_queued_strip_with_theme, QueuedStripHitMap,
};
use super::chrome::render_subagent_strip;
use super::composer::{
    composer_text_width, layout_composer_visual_rows_styled, render_composer_pane,
};
use super::group_pane::{render_group_pane_with_borders, GroupPaneOptions};
use super::layout::{rounded_block, theme_text_style};
use super::panes::{
    render_agent_transcript_pane_for_slot, render_terminal_pane_opts_with_color_support,
    render_worktree_diff_pane_opts,
};

pub fn visible_split_subagent_count(state: &AppState) -> usize {
    let running_count = |tid: &str| -> usize {
        state
            .thread_store
            .thread_subagents
            .get(tid)
            .map_or(0, |subs| {
                subs.iter()
                    .filter(|s| s.status == SubagentStatus::Running)
                    .count()
            })
    };
    if !state.split.is_split() {
        return running_count(state.active_thread_id());
    }
    let showing_worktrees_diff = state.is_worktree_diff_preview();
    let stage_visible = !state
        .split
        .is_four_grid_stage_demounted(state.is_stage_preview_active());
    let preview_tid = state.stage_override_preview_id();

    let mut seen: HashSet<&str> = HashSet::new();
    let mut total = 0usize;
    for tid in &state.split.pinned {
        let tid = tid.as_str();
        if !state.is_terminal_thread(tid) && !state.is_group_thread(tid) && seen.insert(tid) {
            total += running_count(tid);
        }
    }
    if stage_visible
        && !showing_worktrees_diff
        && !state.is_trace_inspector_visible()
        && !state.is_control_tower_visible()
        && state.active_stage_view().is_none()
    {
        if let Some(tid) = preview_tid.or(state.split.active_stage.as_deref()) {
            if !state.is_terminal_thread(tid) && !state.is_group_thread(tid) && seen.insert(tid) {
                total += running_count(tid);
            }
        }
    }
    total
}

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
    pub(super) subagent_max_scroll: Option<usize>,
    pub(super) trace_max_scroll: Option<usize>,
    pub(super) trace_scroll_y: usize,
    pub(super) tower_max_scroll: Option<usize>,
    pub(super) tower_scroll_y: usize,
    pub(super) tower_hit_map: Vec<TowerHitRow>,
    pub(super) race_max_scroll: Option<usize>,
    pub(super) race_scroll_y: usize,
    pub(super) race_hit_map: Vec<RaceHitRow>,
    pub(super) updated_search: Option<TranscriptSearchState>,
    pub(super) queued_strip_hit_map: Option<QueuedStripHitMap>,
    pub(super) link_runs: Vec<ScreenLinkRun>,
    pub(super) occluded_rects: Vec<Rect>,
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
        theme_text_style(theme).add_modifier(Modifier::BOLD)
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
    if (state.interaction.inspected_subagent.is_some()
        || state.is_trace_inspector_visible()
        || state.is_control_tower_visible()
        || state.active_stage_view().is_some())
        && !state.is_worktree_diff_preview()
        && state.split.is_stage_focused()
    {
        return Some(state.split.stage_slot_id());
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

    let slots = state
        .split
        .compute_split_rects_with_preview(main_area, state.is_stage_preview_active());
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
    let mut subagent_max_scroll: Option<usize> = None;
    let mut trace_max_scroll: Option<usize> = None;
    let mut trace_scroll_y = 0usize;
    let mut tower_max_scroll: Option<usize> = None;
    let mut tower_scroll_y = 0usize;
    let mut tower_hit_map = Vec::new();
    let mut race_max_scroll: Option<usize> = None;
    let mut race_scroll_y = 0usize;
    let mut race_hit_map = Vec::new();
    let mut updated_search = None;
    let mut queued_strip_hit_map: Option<QueuedStripHitMap> = None;
    let collect_links = state.interaction.screen_link_overlay.is_some();
    let mut link_runs = Vec::new();
    let mut occluded_rects = Vec::new();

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

        if is_stage && !showing_worktrees_diff {
            if let Some((ref parent_id, ref sa_id)) = state.interaction.inspected_subagent {
                let sub_res = super::subagent_pane::render_subagent_inspector_pane(
                    f,
                    slot.rect,
                    state,
                    theme,
                    super::subagent_pane::SubagentPaneOptions {
                        parent_thread_id: parent_id,
                        subagent_id: sa_id,
                        borders: Borders::ALL,
                        pane_focused,
                        selection_active,
                        slot_id: Some(slot.slot_id),
                        slot_badge: Some(slot.label.as_str()),
                        capture_lines: capture_lines || collect_links,
                    },
                );
                if collect_links {
                    if let Some(rect) = sub_res.inner_rect {
                        link_runs.extend(super::screen_links::collect_screen_link_runs_from_meta(
                            rect,
                            sub_res.scroll_y,
                            &sub_res.meta,
                        ));
                    }
                }
                subagent_max_scroll = Some(sub_res.max_scroll);
                if pane_focused || right_inner_fallback.is_none() {
                    right_inner_fallback = sub_res.inner_rect;
                }
                rendered_panes.push(SplitPaneHit {
                    slot_id: slot.slot_id,
                    outer_rect: slot.rect,
                    content_inner: sub_res.inner_rect,
                    composer_inner: None,
                    thread_id: None,
                    kind: SplitPaneKind::SubagentInspector,
                    is_pinned: false,
                    is_focused: pane_focused,
                    is_preview: false,
                    scroll_y: sub_res.scroll_y,
                    rendered_lines: if capture_lines {
                        sub_res.lines
                    } else {
                        Arc::new(Vec::new())
                    },
                    rendered_meta: if capture_lines {
                        sub_res.meta
                    } else {
                        Arc::new(Vec::new())
                    },
                });
                continue;
            }
            if let Some(ref trace) = state.interaction.trace_inspector {
                let tr_res = super::trace_pane::render_state_trace_pane(
                    f,
                    slot.rect,
                    state,
                    theme,
                    trace,
                    Borders::ALL,
                    pane_focused,
                    capture_lines || collect_links,
                );
                if collect_links {
                    if let Some(rect) = tr_res.inner_rect {
                        link_runs.extend(super::screen_links::collect_screen_link_runs_from_meta(
                            rect,
                            tr_res.scroll_y,
                            &tr_res.meta,
                        ));
                    }
                }
                trace_max_scroll = Some(tr_res.max_scroll);
                trace_scroll_y = tr_res.scroll_y;
                if pane_focused || right_inner_fallback.is_none() {
                    right_inner_fallback = tr_res.inner_rect;
                }
                rendered_panes.push(SplitPaneHit {
                    slot_id: slot.slot_id,
                    outer_rect: slot.rect,
                    content_inner: tr_res.inner_rect,
                    composer_inner: None,
                    thread_id: None,
                    kind: SplitPaneKind::TraceInspector,
                    is_pinned: false,
                    is_focused: pane_focused,
                    is_preview: false,
                    scroll_y: tr_res.scroll_y,
                    rendered_lines: if capture_lines {
                        tr_res.lines
                    } else {
                        Arc::new(Vec::new())
                    },
                    rendered_meta: if capture_lines {
                        tr_res.meta
                    } else {
                        Arc::new(Vec::new())
                    },
                });
                continue;
            }
            match state.active_stage_view() {
                Some(StageViewId::ControlTower) => {
                    if let Some(ref tower) = state.interaction.control_tower {
                        let tw_res = super::tower_pane::render_control_tower_pane(
                            f,
                            slot.rect,
                            state,
                            theme,
                            tower,
                            Borders::ALL,
                            pane_focused,
                            Some(slot.label.as_str()),
                            home_dir,
                        );
                        tower_max_scroll = Some(tw_res.max_scroll);
                        tower_scroll_y = tw_res.scroll_y;
                        tower_hit_map = tw_res.hit_map;
                        if pane_focused || right_inner_fallback.is_none() {
                            right_inner_fallback = tw_res.inner_rect;
                        }
                        rendered_panes.push(SplitPaneHit {
                            slot_id: slot.slot_id,
                            outer_rect: slot.rect,
                            content_inner: tw_res.inner_rect,
                            composer_inner: None,
                            thread_id: None,
                            kind: SplitPaneKind::StageView(StageViewId::ControlTower),
                            is_pinned: false,
                            is_focused: pane_focused,
                            is_preview: false,
                            scroll_y: tw_res.scroll_y,
                            rendered_lines: Arc::new(Vec::new()),
                            rendered_meta: Arc::new(Vec::new()),
                        });
                        continue;
                    }
                }
                Some(StageViewId::RaceScorecard) => {
                    if let Some(ref scorecard) = state.interaction.race_scorecard {
                        let rc_res = super::race_pane::render_race_scorecard_pane(
                            f,
                            slot.rect,
                            state,
                            theme,
                            scorecard,
                            Borders::ALL,
                            pane_focused,
                            Some(slot.label.as_str()),
                        );
                        race_max_scroll = Some(rc_res.max_scroll);
                        race_scroll_y = rc_res.scroll_y;
                        race_hit_map = rc_res.hit_map;
                        if pane_focused || right_inner_fallback.is_none() {
                            right_inner_fallback = rc_res.inner_rect;
                        }
                        rendered_panes.push(SplitPaneHit {
                            slot_id: slot.slot_id,
                            outer_rect: slot.rect,
                            content_inner: rc_res.inner_rect,
                            composer_inner: None,
                            thread_id: None,
                            kind: SplitPaneKind::StageView(StageViewId::RaceScorecard),
                            is_pinned: false,
                            is_focused: pane_focused,
                            is_preview: false,
                            scroll_y: rc_res.scroll_y,
                            rendered_lines: Arc::new(Vec::new()),
                            rendered_meta: Arc::new(Vec::new()),
                        });
                        continue;
                    }
                }
                None => {}
            }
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
            let is_primary_target = pane_focused
                || (tree_focused && (is_preview || (preview.is_none() && tid == active_id)));
            if is_primary_target {
                primary_thread_id = tid.to_string();
                primary_max_scroll = g_res.max_scroll;
                primary_transcript_inner_height = slot.rect.height.saturating_sub(2);
                primary_scroll_y = g_res.scroll_y;
            }
            if pane_focused || is_primary_target || right_inner_fallback.is_none() {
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

        let slot_subagents = state
            .thread_store
            .thread_subagents
            .get(tid)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let desired_strip_h = if state.ui_prefs.chrome_visibility.show_subagents {
            subagent_strip_height(slot_subagents.len())
        } else {
            0
        };
        let min_transcript = 3u16.min(slot.rect.height);

        let (
            transcript_area,
            plan_area,
            queued_area,
            composer_area,
            subagent_area,
            composer_layout_opt,
        ) = if owns_composer && slot.rect.height >= 6 {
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
            let avail_below = slot.rect.height.saturating_sub(min_transcript);
            let comp_h = desired_comp_h.min(avail_below);
            let plan_rows = if !is_preview && tid == active_id {
                plan_strip_height(state, false).min(avail_below.saturating_sub(comp_h))
            } else {
                0
            };
            let queued_rows = if !is_preview && tid == active_id {
                queued_strip_height(state, false)
                    .min(avail_below.saturating_sub(comp_h + plan_rows))
            } else {
                0
            };
            let avail_for_strip = avail_below.saturating_sub(comp_h + plan_rows + queued_rows);
            let strip_h = if desired_strip_h > 0 && avail_for_strip >= 3 {
                desired_strip_h.min(avail_for_strip)
            } else {
                0
            };
            let transcript_h = slot
                .rect
                .height
                .saturating_sub(comp_h + plan_rows + queued_rows + strip_h);
            let t_rect = Rect::new(slot.rect.x, slot.rect.y, slot.rect.width, transcript_h);
            let p_rect = (plan_rows > 0).then(|| {
                Rect::new(
                    slot.rect.x,
                    slot.rect.y + transcript_h,
                    slot.rect.width,
                    plan_rows,
                )
            });
            let q_rect = (queued_rows > 0).then(|| {
                Rect::new(
                    slot.rect.x,
                    slot.rect.y + transcript_h + plan_rows,
                    slot.rect.width,
                    queued_rows,
                )
            });
            let c_rect = (comp_h > 0).then(|| {
                Rect::new(
                    slot.rect.x,
                    slot.rect.y + transcript_h + plan_rows + queued_rows,
                    slot.rect.width,
                    comp_h,
                )
            });
            let s_rect = (strip_h > 0).then(|| {
                Rect::new(
                    slot.rect.x,
                    slot.rect.y + transcript_h + plan_rows + queued_rows + comp_h,
                    slot.rect.width,
                    strip_h,
                )
            });
            (t_rect, p_rect, q_rect, c_rect, s_rect, Some(comp_layout))
        } else {
            let avail_for_strip = slot.rect.height.saturating_sub(min_transcript);
            let strip_h = if desired_strip_h > 0 && avail_for_strip >= 3 {
                desired_strip_h.min(avail_for_strip)
            } else {
                0
            };
            let transcript_h = slot.rect.height.saturating_sub(strip_h);
            let t_rect = Rect::new(slot.rect.x, slot.rect.y, slot.rect.width, transcript_h);
            let s_rect = (strip_h > 0).then(|| {
                Rect::new(
                    slot.rect.x,
                    slot.rect.y + transcript_h,
                    slot.rect.width,
                    strip_h,
                )
            });
            (t_rect, None, None, None, s_rect, None)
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
        if collect_links {
            link_runs.extend(t_res.link_runs);
        }
        if t_res.updated_search.is_some() {
            updated_search = t_res.updated_search;
        }

        if let Some(p_area) = plan_area {
            render_plan_strip_with_theme(f, p_area, state, theme);
        }

        if let Some(q_area) = queued_area {
            if let Some(hit_map) = render_queued_strip_with_theme(f, q_area, state, tid, theme) {
                queued_strip_hit_map = Some(hit_map);
            }
        }

        let slot_composer_inner = if let (Some(c_area), Some(c_layout)) =
            (composer_area, composer_layout_opt)
        {
            let composer_focused = pane_focused && !tree_focused && state.focused_pane() == FocusedPane::Composer;
            let c_res = render_composer_pane(
                f,
                c_area,
                state,
                theme,
                tid,
                composer_focused,
                c_layout,
            );
            composer_scroll_y = c_res.scroll_y;
            composer_inner = c_res.inner;
            if let Some(popup_rect) = c_res.popup_area {
                occluded_rects.push(popup_rect);
            }
            c_res.inner
        } else {
            None
        };

        if let Some(sa_area) = subagent_area {
            render_subagent_strip(f, sa_area, slot_subagents, theme);
        }

        let is_primary_target = pane_focused
            || (tree_focused && (is_preview || (preview.is_none() && tid == active_id)))
            || (!tree_focused && !is_preview && tid == active_id && focused_slot.is_none());
        if is_primary_target {
            primary_thread_id = tid.to_string();
            primary_max_scroll = t_res.max_scroll;
            primary_transcript_inner_height = transcript_area.height.saturating_sub(2);
            primary_scroll_y = t_res.scroll_y;
            primary_lines = Arc::clone(&t_res.lines);
            primary_meta = Arc::clone(&t_res.meta);
        }
        if pane_focused || is_primary_target || right_inner_fallback.is_none() {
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
        subagent_max_scroll,
        trace_max_scroll,
        trace_scroll_y,
        tower_max_scroll,
        tower_scroll_y,
        tower_hit_map,
        race_max_scroll,
        race_scroll_y,
        race_hit_map,
        updated_search,
        queued_strip_hit_map,
        link_runs,
        occluded_rects,
    }
}

#[cfg(test)]
mod tests {
    use super::visible_split_subagent_count;
    use crate::app::{App, FocusedPane, SidebarView, ThreadItem};
    use crate::engine_port::{SubagentSnapshot, SubagentStatus, ThreadMeta};
    use grein_core::ThreadKind;

    fn sub(id: &str) -> SubagentSnapshot {
        SubagentSnapshot {
            id: id.to_string(),
            role: "Worker".to_string(),
            agent_type: "research".to_string(),
            model: None,
            activity: None,
            status: SubagentStatus::Running,
            started_at_ms: 0,
        }
    }

    #[test]
    fn visible_split_subagent_count_aggregates_visible_agent_slots_and_respects_worktree_diff() {
        let mut app = App::new();
        for (id, kind) in [
            ("a1", ThreadKind::Agent),
            ("a2", ThreadKind::Agent),
            ("a3", ThreadKind::Agent),
            ("s1", ThreadKind::Terminal),
        ] {
            app.thread_store.threads.push(ThreadItem {
                id: id.to_string(),
                title: id.to_string(),
                custom_name: None,
                anchors: Vec::new(),
            });
            app.thread_store.thread_meta.insert(
                id.to_string(),
                ThreadMeta {
                    thread_id: id.to_string(),
                    kind,
                    ..ThreadMeta::default()
                },
            );
        }
        app.thread_store.active_thread_id = "a1".to_string();
        app.thread_store.thread_subagents.insert("a1".into(), vec![sub("1")]);
        app.thread_store.thread_subagents.insert("a2".into(), vec![sub("2"), sub("3")]);
        app.thread_store.thread_subagents.insert("a3".into(), vec![sub("4"), sub("5"), sub("6")]);

        // Non-split: active thread only
        assert_eq!(visible_split_subagent_count(&app), 1);

        // Split: a2 pinned + a1 on Stage -> 1 + 2 = 3 (a3 is off-stage so excluded)
        app.split.pin_next_available("a2").unwrap();
        app.split.sync_active_selection("a1");
        assert_eq!(visible_split_subagent_count(&app), 3);

        // Worktrees sidebar focused replaces Stage with diff -> only pinned a2 (2) remains visible
        app.interaction.focused_pane = FocusedPane::Tree;
        app.worktree_panel.sidebar_view = SidebarView::Worktrees;
        assert_eq!(visible_split_subagent_count(&app), 2);

        // Completed and Failed subagents do not count toward visible running count
        app.worktree_panel.sidebar_view = SidebarView::Grein;
        let mut completed = sub("done");
        completed.status = SubagentStatus::Completed;
        let mut failed = sub("err");
        failed.status = SubagentStatus::Failed;
        app.thread_store
            .thread_subagents
            .get_mut("a2")
            .unwrap()
            .extend([completed, failed]);
        assert_eq!(visible_split_subagent_count(&app), 3);
    }
}
