use std::sync::Arc;

use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::Borders;
use ratatui::Frame;

use crate::app::tower_rows::TowerHitRow;
use crate::app::{AppState, RaceHitRow, SnapshotHitRow, TranscriptRenderCache};
use crate::markdown::LineMeta;
use crate::search::TranscriptSearchState;
use crate::split::{SlotId, SplitPaneKind};
use crate::stage_views::StageViewId;
use crate::terminal::ScreenLinkRun;
use crate::theme::ThemePalette;

use super::group_pane::{render_group_pane, GroupPaneOptions};
use super::panes::{
    render_agent_transcript_pane, render_terminal_pane_with_color_support,
    render_worktree_diff_pane, render_worktree_diff_pane_opts,
};
use super::{race_pane, screen_links, snapshots_pane, subagent_pane, tower_pane, trace_pane};

pub(super) struct SinglePaneOverlayFlags {
    pub(super) show_composer: bool,
    pub(super) suppress_subagent_strip: bool,
}

pub(super) fn single_pane_overlay_flags(
    state: &AppState,
    showing_worktrees_diff: bool,
    active_is_terminal: bool,
    display_is_terminal: bool,
    display_is_group: bool,
) -> SinglePaneOverlayFlags {
    let showing_subagent_inspector =
        !showing_worktrees_diff && state.interaction.inspected_subagent.is_some();
    let showing_trace_inspector = !showing_worktrees_diff
        && !showing_subagent_inspector
        && state.is_trace_inspector_visible();
    let showing_stage_view = (!showing_worktrees_diff
        && !showing_subagent_inspector
        && !showing_trace_inspector)
        .then(|| state.active_stage_view())
        .flatten()
        .is_some();
    let any_inspector_or_stage_view =
        showing_subagent_inspector || showing_trace_inspector || showing_stage_view;
    SinglePaneOverlayFlags {
        show_composer: !active_is_terminal
            && !display_is_terminal
            && !display_is_group
            && !showing_worktrees_diff
            && !any_inspector_or_stage_view,
        suppress_subagent_strip: any_inspector_or_stage_view,
    }
}

pub(super) struct StageOverlayContext<'a> {
    pub(super) area: Rect,
    pub(super) showing_worktrees_diff: bool,
    pub(super) borders: Borders,
    pub(super) pane_focused: bool,
    pub(super) selection_active: bool,
    pub(super) slot_id: Option<SlotId>,
    pub(super) slot_badge: Option<&'a str>,
    pub(super) capture_lines: bool,
    pub(super) collect_links: bool,
    pub(super) home_dir: Option<&'a str>,
}

pub(super) struct StageOverlayRender {
    pub(super) kind: SplitPaneKind,
    pub(super) inner_rect: Option<Rect>,
    pub(super) scroll_y: usize,
    pub(super) max_scroll: usize,
    pub(super) lines: Arc<Vec<Line<'static>>>,
    pub(super) meta: Arc<Vec<LineMeta>>,
    pub(super) link_runs: Vec<ScreenLinkRun>,
    pub(super) tower_hit_map: Vec<TowerHitRow>,
    pub(super) race_hit_map: Vec<RaceHitRow>,
    pub(super) snapshots_hit_map: Vec<SnapshotHitRow>,
    pub(super) snapshots_diff_max_scroll: Option<usize>,
    pub(super) snapshots_diff_scroll_y: Option<usize>,
    pub(super) snapshots_diff_viewport_height: Option<usize>,
}

impl StageOverlayRender {
    fn for_stage_view(
        view: StageViewId,
        inner_rect: Option<Rect>,
        scroll_y: usize,
        max_scroll: usize,
    ) -> Self {
        Self {
            kind: SplitPaneKind::StageView(view),
            inner_rect,
            scroll_y,
            max_scroll,
            lines: Arc::new(Vec::new()),
            meta: Arc::new(Vec::new()),
            link_runs: Vec::new(),
            tower_hit_map: Vec::new(),
            race_hit_map: Vec::new(),
            snapshots_hit_map: Vec::new(),
            snapshots_diff_max_scroll: None,
            snapshots_diff_scroll_y: None,
            snapshots_diff_viewport_height: None,
        }
    }
}

pub(super) fn try_render_stage_overlay(
    f: &mut Frame,
    state: &AppState,
    theme: &ThemePalette,
    ctx: StageOverlayContext<'_>,
) -> Option<StageOverlayRender> {
    if ctx.showing_worktrees_diff {
        let diff_res = if ctx.slot_id.is_none() {
            render_worktree_diff_pane(
                f,
                ctx.area,
                state,
                theme,
                ctx.capture_lines,
                ctx.home_dir,
            )
        } else {
            render_worktree_diff_pane_opts(
                f,
                ctx.area,
                state,
                theme,
                ctx.capture_lines,
                ctx.borders,
                ctx.selection_active,
                ctx.slot_id,
                ctx.home_dir,
            )
        };
        return Some(StageOverlayRender {
            kind: SplitPaneKind::WorktreeDiff,
            inner_rect: diff_res.inner_rect,
            scroll_y: diff_res.scroll_y,
            max_scroll: diff_res.max_scroll,
            lines: diff_res.lines,
            meta: diff_res.meta,
            link_runs: Vec::new(),
            tower_hit_map: Vec::new(),
            race_hit_map: Vec::new(),
            snapshots_hit_map: Vec::new(),
            snapshots_diff_max_scroll: None,
            snapshots_diff_scroll_y: None,
            snapshots_diff_viewport_height: None,
        });
    }

    if let Some((ref parent_id, ref sa_id)) = state.interaction.inspected_subagent {
        let sub_res = subagent_pane::render_subagent_inspector_pane(
            f,
            ctx.area,
            state,
            theme,
            subagent_pane::SubagentPaneOptions {
                parent_thread_id: parent_id,
                subagent_id: sa_id,
                borders: ctx.borders,
                pane_focused: ctx.pane_focused,
                selection_active: ctx.selection_active,
                slot_id: ctx.slot_id,
                slot_badge: ctx.slot_badge,
                capture_lines: ctx.capture_lines || ctx.collect_links,
            },
        );
        let mut link_runs = Vec::new();
        if ctx.collect_links {
            if let Some(rect) = sub_res.inner_rect {
                link_runs.extend(screen_links::collect_screen_link_runs_from_meta(
                    rect,
                    sub_res.scroll_y,
                    &sub_res.meta,
                ));
            }
        }
        return Some(StageOverlayRender {
            kind: SplitPaneKind::SubagentInspector,
            inner_rect: sub_res.inner_rect,
            scroll_y: sub_res.scroll_y,
            max_scroll: sub_res.max_scroll,
            lines: if ctx.capture_lines {
                sub_res.lines
            } else {
                Arc::new(Vec::new())
            },
            meta: if ctx.capture_lines {
                sub_res.meta
            } else {
                Arc::new(Vec::new())
            },
            link_runs,
            tower_hit_map: Vec::new(),
            race_hit_map: Vec::new(),
            snapshots_hit_map: Vec::new(),
            snapshots_diff_max_scroll: None,
            snapshots_diff_scroll_y: None,
            snapshots_diff_viewport_height: None,
        });
    }

    if let Some(ref trace) = state.interaction.trace_inspector {
        let tr_res = trace_pane::render_state_trace_pane(
            f,
            ctx.area,
            state,
            theme,
            trace,
            ctx.borders,
            ctx.pane_focused,
            ctx.capture_lines || ctx.collect_links,
        );
        let mut link_runs = Vec::new();
        if ctx.collect_links {
            if let Some(rect) = tr_res.inner_rect {
                link_runs.extend(screen_links::collect_screen_link_runs_from_meta(
                    rect,
                    tr_res.scroll_y,
                    &tr_res.meta,
                ));
            }
        }
        return Some(StageOverlayRender {
            kind: SplitPaneKind::TraceInspector,
            inner_rect: tr_res.inner_rect,
            scroll_y: tr_res.scroll_y,
            max_scroll: tr_res.max_scroll,
            lines: if ctx.capture_lines {
                tr_res.lines
            } else {
                Arc::new(Vec::new())
            },
            meta: if ctx.capture_lines {
                tr_res.meta
            } else {
                Arc::new(Vec::new())
            },
            link_runs,
            tower_hit_map: Vec::new(),
            race_hit_map: Vec::new(),
            snapshots_hit_map: Vec::new(),
            snapshots_diff_max_scroll: None,
            snapshots_diff_scroll_y: None,
            snapshots_diff_viewport_height: None,
        });
    }

    match state.active_stage_view() {
        Some(StageViewId::ControlTower) => {
            if let Some(ref tower) = state.interaction.control_tower {
                let tw_res = tower_pane::render_control_tower_pane(
                    f,
                    ctx.area,
                    state,
                    theme,
                    tower,
                    ctx.borders,
                    ctx.pane_focused,
                    ctx.slot_badge,
                    ctx.home_dir,
                );
                let mut res = StageOverlayRender::for_stage_view(
                    StageViewId::ControlTower,
                    tw_res.inner_rect,
                    tw_res.scroll_y,
                    tw_res.max_scroll,
                );
                res.tower_hit_map = tw_res.hit_map;
                return Some(res);
            }
        }
        Some(StageViewId::RaceScorecard) => {
            if let Some(ref scorecard) = state.interaction.race_scorecard {
                let rc_res = race_pane::render_race_scorecard_pane(
                    f,
                    ctx.area,
                    state,
                    theme,
                    scorecard,
                    ctx.borders,
                    ctx.pane_focused,
                    ctx.slot_badge,
                );
                let mut res = StageOverlayRender::for_stage_view(
                    StageViewId::RaceScorecard,
                    rc_res.inner_rect,
                    rc_res.scroll_y,
                    rc_res.max_scroll,
                );
                res.race_hit_map = rc_res.hit_map;
                return Some(res);
            }
        }
        Some(StageViewId::Snapshots) => {
            if let Some(ref timeline) = state.interaction.snapshots_timeline {
                let sn_res = snapshots_pane::render_snapshots_timeline_pane(
                    f,
                    ctx.area,
                    state,
                    theme,
                    timeline,
                    ctx.borders,
                    ctx.pane_focused,
                    ctx.slot_badge,
                    ctx.home_dir,
                );
                let mut res = StageOverlayRender::for_stage_view(
                    StageViewId::Snapshots,
                    sn_res.inner_rect,
                    sn_res.scroll_y,
                    sn_res.max_scroll,
                );
                res.snapshots_hit_map = sn_res.hit_map;
                res.snapshots_diff_max_scroll = sn_res.diff_max_scroll;
                res.snapshots_diff_scroll_y = sn_res.diff_scroll_y;
                res.snapshots_diff_viewport_height = sn_res.diff_viewport_height;
                return Some(res);
            }
        }
        None => {}
    }

    None
}

pub(super) struct SinglePaneRightContext<'a> {
    pub(super) area: Rect,
    pub(super) display_thread_id: &'a str,
    pub(super) preview_title: Option<&'a str>,
    pub(super) is_preview: bool,
    pub(super) display_is_terminal: bool,
    pub(super) display_is_group: bool,
    pub(super) tree_focused: bool,
    pub(super) transcript_focused: bool,
    pub(super) terminal_focused: bool,
    pub(super) show_composer: bool,
    pub(super) showing_worktrees_diff: bool,
    pub(super) capture_lines: bool,
    pub(super) truecolor: bool,
    pub(super) home_dir: Option<&'a str>,
    pub(super) initial_cwd: Option<&'a str>,
}

pub(super) struct SinglePaneRightOutput {
    pub(super) max_scroll: usize,
    pub(super) transcript_inner_height: u16,
    pub(super) terminal_inner_size: Option<(u16, u16)>,
    pub(super) updated_search: Option<TranscriptSearchState>,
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
    pub(super) snapshots_max_scroll: Option<usize>,
    pub(super) snapshots_scroll_y: usize,
    pub(super) snapshots_hit_map: Vec<SnapshotHitRow>,
    pub(super) snapshots_diff_max_scroll: Option<usize>,
    pub(super) snapshots_diff_scroll_y: Option<usize>,
    pub(super) snapshots_diff_viewport_height: Option<usize>,
    pub(super) right_inner: Option<Rect>,
    pub(super) transcript_scroll_y: usize,
    pub(super) rendered_lines: Arc<Vec<Line<'static>>>,
    pub(super) rendered_meta: Arc<Vec<LineMeta>>,
    pub(super) link_runs: Vec<ScreenLinkRun>,
}

pub(super) fn render_single_pane_right_pane(
    f: &mut Frame,
    state: &AppState,
    theme: &ThemePalette,
    ctx: SinglePaneRightContext<'_>,
    cache: Option<&mut TranscriptRenderCache>,
) -> SinglePaneRightOutput {
    let mut out = SinglePaneRightOutput {
        max_scroll: 0,
        transcript_inner_height: ctx.area.height.saturating_sub(2),
        terminal_inner_size: None,
        updated_search: None,
        worktree_diff_scroll: state.worktree_panel.worktree_diff_scroll,
        worktree_diff_max_scroll: state.worktree_panel.worktree_diff_max_scroll,
        subagent_max_scroll: None,
        trace_max_scroll: None,
        trace_scroll_y: 0,
        tower_max_scroll: None,
        tower_scroll_y: 0,
        tower_hit_map: Vec::new(),
        race_max_scroll: None,
        race_scroll_y: 0,
        race_hit_map: Vec::new(),
        snapshots_max_scroll: None,
        snapshots_scroll_y: 0,
        snapshots_hit_map: Vec::new(),
        snapshots_diff_max_scroll: None,
        snapshots_diff_scroll_y: None,
        snapshots_diff_viewport_height: None,
        right_inner: None,
        transcript_scroll_y: 0,
        rendered_lines: Arc::new(Vec::new()),
        rendered_meta: Arc::new(Vec::new()),
        link_runs: Vec::new(),
    };
    let single_borders = if state.ui_prefs.sidebar_hidden {
        Borders::TOP | Borders::BOTTOM
    } else {
        Borders::ALL
    };
    let collect_links = state.interaction.screen_link_overlay.is_some();

    if let Some(overlay) = try_render_stage_overlay(
        f,
        state,
        theme,
        StageOverlayContext {
            area: ctx.area,
            showing_worktrees_diff: ctx.showing_worktrees_diff,
            borders: single_borders,
            pane_focused: !ctx.tree_focused,
            selection_active: true,
            slot_id: None,
            slot_badge: None,
            capture_lines: ctx.capture_lines,
            collect_links,
            home_dir: ctx.home_dir,
        },
    ) {
        out.right_inner = overlay.inner_rect;
        match overlay.kind {
            SplitPaneKind::WorktreeDiff => {
                out.worktree_diff_scroll = overlay.scroll_y;
                out.worktree_diff_max_scroll = overlay.max_scroll;
                out.rendered_lines = overlay.lines;
                out.rendered_meta = overlay.meta;
            }
            SplitPaneKind::SubagentInspector => {
                out.subagent_max_scroll = Some(overlay.max_scroll);
                out.max_scroll = overlay.max_scroll;
                out.transcript_scroll_y = overlay.scroll_y;
                out.link_runs = overlay.link_runs;
                out.rendered_lines = overlay.lines;
                out.rendered_meta = overlay.meta;
            }
            SplitPaneKind::TraceInspector => {
                out.trace_max_scroll = Some(overlay.max_scroll);
                out.trace_scroll_y = overlay.scroll_y;
                out.max_scroll = overlay.max_scroll;
                out.transcript_scroll_y = overlay.scroll_y;
                out.link_runs = overlay.link_runs;
                out.rendered_lines = overlay.lines;
                out.rendered_meta = overlay.meta;
            }
            SplitPaneKind::StageView(StageViewId::ControlTower) => {
                out.tower_max_scroll = Some(overlay.max_scroll);
                out.tower_scroll_y = overlay.scroll_y;
                out.tower_hit_map = overlay.tower_hit_map;
                out.max_scroll = overlay.max_scroll;
                out.transcript_scroll_y = overlay.scroll_y;
            }
            SplitPaneKind::StageView(StageViewId::RaceScorecard) => {
                out.race_max_scroll = Some(overlay.max_scroll);
                out.race_scroll_y = overlay.scroll_y;
                out.race_hit_map = overlay.race_hit_map;
                out.max_scroll = overlay.max_scroll;
                out.transcript_scroll_y = overlay.scroll_y;
            }
            SplitPaneKind::StageView(StageViewId::Snapshots) => {
                out.snapshots_max_scroll = Some(overlay.max_scroll);
                out.snapshots_scroll_y = overlay.scroll_y;
                out.snapshots_hit_map = overlay.snapshots_hit_map;
                out.snapshots_diff_max_scroll = overlay.snapshots_diff_max_scroll;
                out.snapshots_diff_scroll_y = overlay.snapshots_diff_scroll_y;
                out.snapshots_diff_viewport_height = overlay.snapshots_diff_viewport_height;
                out.max_scroll = overlay.max_scroll;
                out.transcript_scroll_y = overlay.scroll_y;
            }
            _ => {}
        }
        return out;
    }

    if ctx.display_is_terminal {
        out.right_inner = render_terminal_pane_with_color_support(
            f,
            ctx.area,
            state,
            theme,
            ctx.display_thread_id,
            ctx.preview_title,
            ctx.terminal_focused,
            ctx.truecolor,
            ctx.home_dir,
        );
        out.terminal_inner_size = out.right_inner.map(|r| (r.height, r.width));
    } else if ctx.display_is_group {
        let g_res = render_group_pane(
            f,
            ctx.area,
            state,
            theme,
            GroupPaneOptions {
                group_id: ctx.display_thread_id,
                is_preview: ctx.is_preview,
                focused: ctx.tree_focused,
                borders: Borders::ALL,
                slot_badge: None,
                home_dir: ctx.home_dir,
            },
        );
        out.max_scroll = g_res.max_scroll;
        out.transcript_scroll_y = g_res.scroll_y;
        out.right_inner = g_res.inner_rect;
    } else {
        let t_res = render_agent_transcript_pane(
            f,
            ctx.area,
            state,
            theme,
            ctx.display_thread_id,
            ctx.is_preview,
            false,
            ctx.transcript_focused,
            single_borders,
            true,
            true,
            ctx.is_preview || !ctx.show_composer,
            ctx.capture_lines,
            ctx.truecolor,
            ctx.home_dir,
            ctx.initial_cwd,
            cache,
        );
        out.max_scroll = t_res.max_scroll;
        out.right_inner = t_res.inner_rect;
        out.transcript_scroll_y = t_res.scroll_y;
        out.updated_search = t_res.updated_search;
        out.rendered_lines = t_res.lines;
        out.rendered_meta = t_res.meta;
        out.link_runs = t_res.link_runs;
    }

    out
}
