mod agent_picker;
mod checklist;
mod chrome;
mod composer;
mod group_pane;
mod help_modal;
mod layout;
pub mod live_phase;
mod modals;
pub mod pane_telemetry;
mod palette_modal;
mod panes;
mod permission_modal;
mod pin_modal;
mod profile_modal;
pub mod queued_strip;
pub mod quick_switcher_modal;
mod race_modal;
pub mod race_pane;
pub mod screen_links;
mod session_picker;
mod settings_modal;
pub(crate) mod side_question_modal;
mod sidebar;
mod sidebar_subagents;
mod sidebar_worktrees;
mod slash_popup;
mod split_panes;
mod subagent_pane;
mod terminal_pane;
pub mod tower_pane;
pub(crate) mod trace_bars;
pub(crate) mod trace_pane;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_race_pane;
#[cfg(test)]
mod tests_tower_pane;

pub use checklist::{plan_strip_height, render_plan_strip};
pub(crate) use chrome::format_elapsed_ms;
#[allow(unused_imports)]
pub(crate) use composer::{
    composer_gutter_width, composer_text_width, layout_composer_visual_rows,
    layout_composer_visual_rows_styled, ComposerVisualLayout, ComposerVisualRow,
};
pub use help_modal::{fuzzy_match_positions, HelpEntry};
pub(crate) use layout::apply_composer_auto_grow;
pub(crate) use layout::rounded_block;
pub use layout::{
    border_style, compute_app_layout, compute_sidebar_width, render_markdown_lines, theme_text_fg,
    theme_text_style,
};
pub(crate) use layout::contrast_fg_for_bg;
pub use panes::{build_transcript_wrapped_lines, build_transcript_wrapped_lines_with_meta};
pub(crate) use profile_modal::badge_tone_color;
pub use queued_strip::{queued_strip_height, QueuedStripHitMap, QueuedStripItemHit};
pub use screen_links::collect_screen_link_runs_from_meta;
pub use settings_modal::SettingsModalHitMap;
pub use side_question_modal::SideQuestionModalHitMap;
pub use sidebar::render_tree_view;

use std::borrow::Cow;
use std::io::IsTerminal;
use std::sync::{Arc, OnceLock};

use crate::app::tower_rows::TowerHitRow;
use crate::app::{
    AppState, FocusedPane, OverlayModal, PaneFocus, RaceHitRow, TranscriptRenderCache, UrgentModal,
};
use crate::engine_port::{SubagentSnapshot, SubagentStatus};
use crate::layout::subagent_strip_height;
use crate::markdown::LineMeta;
use crate::search::TranscriptSearchState;
use crate::selection::PaneRects;
use crate::split::SplitPaneHit;
use crate::theme::ThemePalette;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;

use agent_picker::render_agent_picker_modal;
use checklist::render_plan_strip_with_theme;
use chrome::{render_status_bar_with_theme, render_subagent_strip};
use composer::render_composer_pane;
use group_pane::render_group_pane;
use help_modal::render_help_modal;
use layout::compute_app_layout_with_home;
use modals::{
    render_action_confirm_modal, render_config_picker_modal, render_quit_confirm_modal,
    render_theme_picker_modal, render_thread_delete_modal, render_worktree_delete_modal,
};
use panes::{render_agent_transcript_pane, render_terminal_pane_with_color_support, render_worktree_diff_pane};
use permission_modal::render_permission_modal;
use queued_strip::render_queued_strip_with_theme;
use quick_switcher_modal::render_quick_switcher_modal;
use session_picker::render_session_picker_modal;
use sidebar::{render_tree_view_inner_with_theme, selected_tree_thread, TreeRenderResult};

fn resolve_runtime_truecolor() -> bool {
    static TRUECOLOR_CACHE: OnceLock<bool> = OnceLock::new();
    *TRUECOLOR_CACHE.get_or_init(|| {
        let is_interactive_tty = std::io::stdout().is_terminal()
            && !matches!(std::env::var("TERM").ok().as_deref(), Some("dumb"))
            && crossterm::terminal::is_raw_mode_enabled().unwrap_or(false);
        if is_interactive_tty {
            crate::theme::detect_terminal_truecolor()
        } else {
            true
        }
    })
}

pub struct FrameLayoutOutput {
    pub thread_id: String,
    pub max_scroll: usize,
    pub tree_scroll: u16,
    pub worktree_scroll: usize,
    pub worktree_diff_scroll: usize,
    pub worktree_diff_max_scroll: usize,
    pub subagent_max_scroll: Option<usize>,
    pub trace_max_scroll: Option<usize>,
    pub trace_scroll_y: usize,
    pub tower_max_scroll: Option<usize>,
    pub tower_scroll_y: usize,
    pub tower_hit_map: Vec<TowerHitRow>,
    pub race_max_scroll: Option<usize>,
    pub race_scroll_y: usize,
    pub race_hit_map: Vec<RaceHitRow>,
    pub transcript_inner_height: u16,
    pub composer_scroll_y: u16,
    pub composer_inner_width: u16,
    pub help_scroll_offset: u16,
    pub help_max_scroll: u16,
    pub permission_scroll_offset: u16,
    pub permission_max_scroll: u16,
    pub frame_area: Rect,
    pub terminal_inner_size: Option<(u16, u16)>,
    pub display_is_preview: bool,
    pub updated_search: Option<TranscriptSearchState>,
    pub pane_rects: PaneRects,
    pub transcript_scroll_y: usize,
    pub rendered_lines: Arc<Vec<Line<'static>>>,
    pub rendered_meta: Arc<Vec<LineMeta>>,
    pub settings_modal_hit_map: Option<SettingsModalHitMap>,
    pub side_question_modal_hit_map: Option<SideQuestionModalHitMap>,
    pub queued_strip_hit_map: Option<QueuedStripHitMap>,
    pub split_rendered_panes: Option<Vec<SplitPaneHit>>,
    pub split_terminal_sizes: Vec<(String, u16, u16)>,
    pub split_agent_max_scrolls: Vec<(String, usize)>,
    pub cursor_pos: Option<Position>,
}

/// Renders the application state into the terminal frame with explicit color support control.
pub fn render_with_color_support(f: &mut Frame, state: &AppState, truecolor: bool) {
    let _ = render_frame_with_color_support(f, state, truecolor, false, None);
}

/// Renders the application state into the terminal frame.
pub fn render(f: &mut Frame, state: &AppState) {
    render_with_color_support(f, state, resolve_runtime_truecolor());
}

/// Renders the application state into the terminal frame and updates viewport scroll bounds.
pub fn render_mut(f: &mut Frame, state: &mut AppState) {
    render_app_mut(f, state);
}

/// Renders all active workspace panes, auto-growing the Composer pane for multi-line input.
pub fn render_app(f: &mut Frame, state: &AppState) {
    render_with_color_support(f, state, resolve_runtime_truecolor());
}

pub fn render_app_mut(f: &mut Frame, state: &mut AppState) {
    render_app_mut_with_color_support(f, state, resolve_runtime_truecolor());
}

/// Renders all active workspace panes, updates viewport scroll bounds, and applies explicit color fallback.
pub fn render_app_mut_with_color_support(
    f: &mut Frame,
    state: &mut AppState,
    truecolor: bool,
) {
    let mut cache = std::mem::take(&mut state.render_cache);
    let output = render_frame_with_color_support(f, state, truecolor, true, Some(&mut cache));
    state.render_cache = cache;
    state.apply_frame_layout(output);
}

/// Renders a full frame into `f` without mutating `state`, returning layout metrics and hit maps.
pub fn render_frame_with_color_support(
    f: &mut Frame,
    state: &AppState,
    truecolor: bool,
    capture_lines: bool,
    cache: Option<&mut TranscriptRenderCache>,
) -> FrameLayoutOutput {
    let theme: Cow<'_, ThemePalette> = if truecolor {
        Cow::Borrowed(&state.ui_prefs.theme_palette)
    } else {
        Cow::Owned(state.ui_prefs.theme_palette.adapt_for_color_support(false))
    };
    render_app_inner(f, state, theme.as_ref(), capture_lines, truecolor, cache)
}

fn render_sidebar_overflow_overlay(
    f: &mut Frame,
    state: &AppState,
    tree_focused: bool,
    tree_result: &TreeRenderResult,
    theme: &ThemePalette,
) -> Option<Rect> {
    if !(tree_focused
        && !state.ui_prefs.sidebar_hidden
        && !state.has_active_modal()
        && !state.is_palette_active()
        && state.interaction.rename_prompt.is_none()
        && state.ui_prefs.sidebar_layout.overflow)
    {
        return None;
    }
    if let Some((ov_x, ov_y, ref ov_line)) = tree_result.overflow_line {
        let max_x = f.area().x + f.area().width;
        let avail_w = max_x.saturating_sub(ov_x);
        let desired_w = (ov_line.width() as u16 + 1).min(avail_w);
        if desired_w > 0 && ov_y < f.area().y + f.area().height {
            let ov_area = Rect::new(ov_x, ov_y, desired_w, 1);
            f.render_widget(
                Paragraph::new(ov_line.clone()).style(Style::default().bg(theme.selection_bg)),
                ov_area,
            );
            return Some(ov_area);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn render_status_and_cursor(
    f: &mut Frame,
    status_bar_area: Rect,
    state: &AppState,
    subagent_count: usize,
    tree_result: &TreeRenderResult,
    effective_search: &TranscriptSearchState,
    theme: &ThemePalette,
) -> Option<Position> {
    if let Some(search_pos) = render_status_bar_with_theme(
        f,
        status_bar_area,
        state,
        subagent_count,
        effective_search,
        theme,
    ) {
        f.set_cursor_position(search_pos);
        return Some(search_pos);
    }

    if let Some(filter_pos) = tree_result.cursor_pos {
        if !state.has_active_modal() {
            f.set_cursor_position(filter_pos);
            return Some(filter_pos);
        }
    }

    None
}

fn render_app_inner(
    f: &mut Frame,
    state: &AppState,
    theme: &ThemePalette,
    capture_lines: bool,
    truecolor: bool,
    cache: Option<&mut TranscriptRenderCache>,
) -> FrameLayoutOutput {
    if theme.bg != Color::Reset {
        f.render_widget(
            Block::default().style(Style::default().bg(theme.bg)),
            f.area(),
        );
    }

    let home_dir = state.cached_home_dir();
    let initial_cwd = state.cached_initial_cwd();
    let active_id = state.active_thread_id();
    let active_is_terminal = state.is_terminal_thread(active_id);
    let tree_focused = state.interaction.focused_pane == PaneFocus::Tree;
    let showing_worktrees_diff = state.is_worktree_diff_preview();
    let preview = state
        .stage_override_preview_id()
        .and_then(|pid| selected_tree_thread(state).filter(|(id, _)| *id == pid));
    let display_thread_id = preview.map(|(id, _)| id).unwrap_or(active_id);
    let display_is_terminal = state.is_terminal_thread(display_thread_id);
    let display_is_group = state.is_group_thread(display_thread_id);
    let active_subagents: &[SubagentSnapshot] = state
        .thread_store
        .thread_subagents
        .get(active_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    if state.split.is_split() {
        let layout = compute_app_layout_with_home(state, f.area(), 0, true, home_dir);
        let tree_result = if state.ui_prefs.sidebar_hidden || layout.tree_area.width == 0 {
            TreeRenderResult {
                tree_scroll: state.thread_store.tree.scroll_offset,
                worktree_scroll: state.worktree_panel.worktree_scroll_offset,
                cursor_pos: None,
                overflow_line: None,
                tree_inner: None,
            }
        } else {
            render_tree_view_inner_with_theme(f, layout.tree_area, state, theme, home_dir)
        };
        let split_out = split_panes::render_split_workspace(
            f,
            layout.transcript_area,
            state,
            theme,
            tree_focused,
            showing_worktrees_diff,
            preview,
            capture_lines,
            truecolor,
            home_dir,
            initial_cwd,
            cache,
        );
        let mut occluded_rects = split_out.occluded_rects;
        if let Some(ov_area) =
            render_sidebar_overflow_overlay(f, state, tree_focused, &tree_result, theme)
        {
            occluded_rects.push(ov_area);
        }
        let visible_sa_count = split_panes::visible_split_subagent_count(state);
        let effective_search = split_out
            .updated_search
            .as_ref()
            .unwrap_or(&state.interaction.transcript_search);
        let cursor_pos = render_status_and_cursor(
            f,
            layout.status_bar_area,
            state,
            visible_sa_count,
            &tree_result,
            effective_search,
            theme,
        );
        let mut rendered_help_scroll = state.modals.help().map_or(0, |h| h.scroll_offset);
        let mut help_max_scroll = state.modals.help().map_or(0, |h| h.max_scroll);
        let mut rendered_permission_scroll = state.modals.permission_scroll_offset;
        let mut permission_max_scroll = state.modals.permission_max_scroll;
        let (settings_modal_hit_map, side_question_modal_hit_map) = render_active_modal_overlay(
            f,
            state,
            theme,
            truecolor,
            home_dir,
            &mut rendered_help_scroll,
            &mut help_max_scroll,
            &mut rendered_permission_scroll,
            &mut permission_max_scroll,
        );
        finalize_screen_link_overlay(
            state,
            split_out.link_runs,
            &occluded_rects,
            side_question_modal_hit_map.as_ref(),
        );
        let terminal_inner_size = split_out
            .terminal_sizes
            .iter()
            .find(|(tid, _, _)| tid == active_id)
            .or_else(|| split_out.terminal_sizes.first())
            .map(|(_, r, c)| (*r, *c));
        return FrameLayoutOutput {
            thread_id: split_out.primary_thread_id,
            max_scroll: split_out.primary_max_scroll,
            tree_scroll: tree_result.tree_scroll,
            worktree_scroll: tree_result.worktree_scroll,
            worktree_diff_scroll: split_out.worktree_diff_scroll,
            worktree_diff_max_scroll: split_out.worktree_diff_max_scroll,
            subagent_max_scroll: split_out.subagent_max_scroll,
            trace_max_scroll: split_out.trace_max_scroll,
            trace_scroll_y: split_out.trace_scroll_y,
            tower_max_scroll: split_out.tower_max_scroll,
            tower_scroll_y: split_out.tower_scroll_y,
            tower_hit_map: split_out.tower_hit_map,
            race_max_scroll: split_out.race_max_scroll,
            race_scroll_y: split_out.race_scroll_y,
            race_hit_map: split_out.race_hit_map,
            transcript_inner_height: split_out.primary_transcript_inner_height,
            composer_scroll_y: split_out.composer_scroll_y,
            composer_inner_width: split_out.composer_inner_width,
            help_scroll_offset: rendered_help_scroll,
            help_max_scroll,
            permission_scroll_offset: rendered_permission_scroll,
            permission_max_scroll,
            frame_area: f.area(),
            terminal_inner_size,
            display_is_preview: preview.is_some(),
            updated_search: split_out.updated_search,
            pane_rects: PaneRects {
                tree_inner: tree_result.tree_inner,
                right_inner: split_out.right_inner_fallback,
                composer_inner: split_out.composer_inner,
            },
            transcript_scroll_y: split_out.primary_scroll_y,
            rendered_lines: split_out.primary_lines,
            rendered_meta: split_out.primary_meta,
            settings_modal_hit_map,
            side_question_modal_hit_map,
            queued_strip_hit_map: split_out.queued_strip_hit_map,
            split_rendered_panes: Some(split_out.rendered_panes),
            split_terminal_sizes: split_out.terminal_sizes,
            split_agent_max_scrolls: split_out.agent_max_scrolls,
            cursor_pos,
        };
    }

    let showing_subagent_inspector =
        !showing_worktrees_diff && state.interaction.inspected_subagent.is_some();
    let showing_trace_inspector = !showing_worktrees_diff
        && !showing_subagent_inspector
        && state.is_trace_inspector_visible();
    let active_stage_view = (!showing_worktrees_diff
        && !showing_subagent_inspector
        && !showing_trace_inspector)
        .then(|| state.active_stage_view())
        .flatten();
    let showing_control_tower =
        active_stage_view == Some(crate::stage_views::StageViewId::ControlTower)
            && state.interaction.control_tower.is_some();
    let showing_race_scorecard =
        active_stage_view == Some(crate::stage_views::StageViewId::RaceScorecard)
            && state.interaction.race_scorecard.is_some();
    let show_composer = !active_is_terminal
        && !display_is_terminal
        && !display_is_group
        && !showing_worktrees_diff
        && !showing_subagent_inspector
        && !showing_trace_inspector
        && !showing_control_tower
        && !showing_race_scorecard;
    let strip_h = if state.ui_prefs.chrome_visibility.show_subagents
        && !showing_subagent_inspector
        && !showing_trace_inspector
        && !showing_control_tower
        && !showing_race_scorecard
    {
        subagent_strip_height(active_subagents.len())
    } else {
        0
    };
    let mut layout =
        compute_app_layout_with_home(state, f.area(), strip_h, !show_composer, home_dir);

    let mut composer_inner_width = 0u16;
    let composer_layout = if show_composer && layout.composer_area.height > 0 {
        composer_inner_width = composer_text_width(layout.composer_area.width);
        let composer_layout = layout_composer_visual_rows_styled(
            &state.composer.input_buffer,
            state.composer.cursor_position,
            Some(composer_inner_width as usize),
            Some(theme),
        );
        let chip_rows = u16::from(!state.composer.pending_attachments.is_empty());
        let visual_line_count = composer_layout.lines.len().max(1) as u16;
        apply_composer_auto_grow(&mut layout, visual_line_count + chip_rows);
        Some(composer_layout)
    } else {
        None
    };

    let focused = state.focused_pane();
    let transcript_focused = matches!(focused, FocusedPane::Transcript);
    let terminal_focused = state.interaction.focused_pane == PaneFocus::Terminal;
    let composer_focused =
        show_composer && state.interaction.focused_pane == PaneFocus::Composer;

    let tree_result = if state.ui_prefs.sidebar_hidden || layout.tree_area.width == 0 {
        TreeRenderResult {
            tree_scroll: state.thread_store.tree.scroll_offset,
            worktree_scroll: state.worktree_panel.worktree_scroll_offset,
            cursor_pos: None,
            overflow_line: None,
            tree_inner: None,
        }
    } else {
        render_tree_view_inner_with_theme(f, layout.tree_area, state, theme, home_dir)
    };

    let mut max_scroll_usize = 0usize;
    let mut transcript_inner_height = layout.transcript_area.height.saturating_sub(2);
    let mut terminal_inner_size = None;
    let mut updated_search: Option<TranscriptSearchState> = None;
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
    let right_inner: Option<Rect>;
    let mut transcript_scroll_y_usize = 0usize;
    let mut rendered_lines: Arc<Vec<Line<'static>>> = Arc::new(Vec::new());
    let mut rendered_meta: Arc<Vec<LineMeta>> = Arc::new(Vec::new());
    let collect_links = state.interaction.screen_link_overlay.is_some();
    let mut link_runs = Vec::new();

    if showing_worktrees_diff {
        let diff_res = render_worktree_diff_pane(
            f,
            layout.transcript_area,
            state,
            theme,
            capture_lines,
            home_dir,
        );
        worktree_diff_scroll = diff_res.scroll_y;
        worktree_diff_max_scroll = diff_res.max_scroll;
        right_inner = diff_res.inner_rect;
        rendered_lines = diff_res.lines;
        rendered_meta = diff_res.meta;
    } else if let Some((ref parent_id, ref sa_id)) = state
        .interaction
        .inspected_subagent
        .as_ref()
        .filter(|_| showing_subagent_inspector)
    {
        let borders = if state.ui_prefs.sidebar_hidden {
            Borders::TOP | Borders::BOTTOM
        } else {
            Borders::ALL
        };
        let sub_res = subagent_pane::render_subagent_inspector_pane(
            f,
            layout.transcript_area,
            state,
            theme,
            subagent_pane::SubagentPaneOptions {
                parent_thread_id: parent_id,
                subagent_id: sa_id,
                borders,
                pane_focused: !tree_focused,
                selection_active: true,
                slot_id: None,
                slot_badge: None,
                capture_lines: capture_lines || collect_links,
            },
        );
        subagent_max_scroll = Some(sub_res.max_scroll);
        max_scroll_usize = sub_res.max_scroll;
        transcript_scroll_y_usize = sub_res.scroll_y;
        right_inner = sub_res.inner_rect;
        if collect_links {
            if let Some(rect) = right_inner {
                link_runs.extend(screen_links::collect_screen_link_runs_from_meta(
                    rect,
                    transcript_scroll_y_usize,
                    &sub_res.meta,
                ));
            }
        }
        if capture_lines {
            rendered_lines = sub_res.lines;
            rendered_meta = sub_res.meta;
        }
    } else if let Some(trace) = state
        .interaction
        .trace_inspector
        .as_ref()
        .filter(|_| showing_trace_inspector)
    {
        let borders = if state.ui_prefs.sidebar_hidden {
            Borders::TOP | Borders::BOTTOM
        } else {
            Borders::ALL
        };
        let tr_res = trace_pane::render_state_trace_pane(
            f,
            layout.transcript_area,
            state,
            theme,
            trace,
            borders,
            !tree_focused,
            capture_lines || collect_links,
        );
        trace_max_scroll = Some(tr_res.max_scroll);
        trace_scroll_y = tr_res.scroll_y;
        max_scroll_usize = tr_res.max_scroll;
        transcript_scroll_y_usize = tr_res.scroll_y;
        right_inner = tr_res.inner_rect;
        if collect_links {
            if let Some(rect) = right_inner {
                link_runs.extend(screen_links::collect_screen_link_runs_from_meta(
                    rect,
                    transcript_scroll_y_usize,
                    &tr_res.meta,
                ));
            }
        }
        if capture_lines {
            rendered_lines = tr_res.lines;
            rendered_meta = tr_res.meta;
        }
    } else if let Some(tower) = state
        .interaction
        .control_tower
        .as_ref()
        .filter(|_| showing_control_tower)
    {
        let borders = if state.ui_prefs.sidebar_hidden {
            Borders::TOP | Borders::BOTTOM
        } else {
            Borders::ALL
        };
        let tw_res = tower_pane::render_control_tower_pane(
            f,
            layout.transcript_area,
            state,
            theme,
            tower,
            borders,
            !tree_focused,
            None,
            home_dir,
        );
        tower_max_scroll = Some(tw_res.max_scroll);
        tower_scroll_y = tw_res.scroll_y;
        tower_hit_map = tw_res.hit_map;
        max_scroll_usize = tw_res.max_scroll;
        transcript_scroll_y_usize = tw_res.scroll_y;
        right_inner = tw_res.inner_rect;
    } else if let Some(scorecard) = state
        .interaction
        .race_scorecard
        .as_ref()
        .filter(|_| showing_race_scorecard)
    {
        let borders = if state.ui_prefs.sidebar_hidden {
            Borders::TOP | Borders::BOTTOM
        } else {
            Borders::ALL
        };
        let rc_res = race_pane::render_race_scorecard_pane(
            f,
            layout.transcript_area,
            state,
            theme,
            scorecard,
            borders,
            !tree_focused,
            None,
        );
        race_max_scroll = Some(rc_res.max_scroll);
        race_scroll_y = rc_res.scroll_y;
        race_hit_map = rc_res.hit_map;
        max_scroll_usize = rc_res.max_scroll;
        transcript_scroll_y_usize = rc_res.scroll_y;
        right_inner = rc_res.inner_rect;
    } else if display_is_terminal {
        right_inner = render_terminal_pane_with_color_support(
            f,
            layout.transcript_area,
            state,
            theme,
            display_thread_id,
            preview.map(|(_, title)| title),
            terminal_focused,
            truecolor,
            home_dir,
        );
        terminal_inner_size = right_inner.map(|r| (r.height, r.width));
    } else if display_is_group {
        let g_res = render_group_pane(
            f,
            layout.transcript_area,
            state,
            theme,
            group_pane::GroupPaneOptions {
                group_id: display_thread_id,
                is_preview: preview.is_some(),
                focused: tree_focused,
                borders: Borders::ALL,
                slot_badge: None,
                home_dir,
            },
        );
        max_scroll_usize = g_res.max_scroll;
        transcript_scroll_y_usize = g_res.scroll_y;
        right_inner = g_res.inner_rect;
    } else {
        let transcript_borders = if state.ui_prefs.sidebar_hidden {
            Borders::TOP | Borders::BOTTOM
        } else {
            Borders::ALL
        };
        transcript_inner_height = layout.transcript_area.height.saturating_sub(2);
        let t_res = render_agent_transcript_pane(
            f,
            layout.transcript_area,
            state,
            theme,
            display_thread_id,
            preview.is_some(),
            false,
            transcript_focused,
            transcript_borders,
            true,
            true,
            preview.is_some() || !show_composer,
            capture_lines,
            truecolor,
            home_dir,
            initial_cwd,
            cache,
        );
        max_scroll_usize = t_res.max_scroll;
        right_inner = t_res.inner_rect;
        transcript_scroll_y_usize = t_res.scroll_y;
        updated_search = t_res.updated_search;
        rendered_lines = t_res.lines;
        rendered_meta = t_res.meta;
        link_runs = t_res.link_runs;
    }

    if let Some(plan_area) = layout.plan_strip_area {
        render_plan_strip_with_theme(f, plan_area, state, theme);
    }

    let queued_strip_hit_map = if let Some(queued_area) = layout.queued_strip_area {
        render_queued_strip_with_theme(f, queued_area, state, active_id, theme)
    } else {
        None
    };

    let mut composer_scroll_y = state.composer.composer_scroll_y;
    let mut composer_inner: Option<Rect> = None;
    let mut occluded_rects = Vec::new();
    if let Some(composer_layout) = composer_layout {
        let c_res = render_composer_pane(
            f,
            layout.composer_area,
            state,
            theme,
            active_id,
            composer_focused,
            composer_layout,
        );
        composer_scroll_y = c_res.scroll_y;
        composer_inner = c_res.inner;
        if let Some(popup_rect) = c_res.popup_area {
            occluded_rects.push(popup_rect);
        }
    }

    if let Some(ov_area) =
        render_sidebar_overflow_overlay(f, state, tree_focused, &tree_result, theme)
    {
        occluded_rects.push(ov_area);
    }

    if let Some(strip_area) = layout.subagent_strip_area {
        render_subagent_strip(f, strip_area, active_subagents, theme);
    }

    let effective_search = updated_search.as_ref().unwrap_or(&state.interaction.transcript_search);
    let active_sa_count = active_subagents
        .iter()
        .filter(|s| s.status == SubagentStatus::Running)
        .count();
    let cursor_pos = render_status_and_cursor(
        f,
        layout.status_bar_area,
        state,
        active_sa_count,
        &tree_result,
        effective_search,
        theme,
    );

    let mut rendered_help_scroll = state.modals.help().map_or(0, |h| h.scroll_offset);
    let mut help_max_scroll = state.modals.help().map_or(0, |h| h.max_scroll);
    let mut rendered_permission_scroll = state.modals.permission_scroll_offset;
    let mut permission_max_scroll = state.modals.permission_max_scroll;
    let (settings_modal_hit_map, side_question_modal_hit_map) = render_active_modal_overlay(
        f,
        state,
        theme,
        truecolor,
        home_dir,
        &mut rendered_help_scroll,
        &mut help_max_scroll,
        &mut rendered_permission_scroll,
        &mut permission_max_scroll,
    );
    finalize_screen_link_overlay(
        state,
        link_runs,
        &occluded_rects,
        side_question_modal_hit_map.as_ref(),
    );

    FrameLayoutOutput {
        thread_id: display_thread_id.to_string(),
        max_scroll: max_scroll_usize,
        tree_scroll: tree_result.tree_scroll,
        worktree_scroll: tree_result.worktree_scroll,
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
        transcript_inner_height,
        composer_scroll_y,
        composer_inner_width,
        help_scroll_offset: rendered_help_scroll,
        help_max_scroll,
        permission_scroll_offset: rendered_permission_scroll,
        permission_max_scroll,
        frame_area: f.area(),
        terminal_inner_size,
        display_is_preview: preview.is_some(),
        updated_search,
        pane_rects: PaneRects {
            tree_inner: tree_result.tree_inner,
            right_inner,
            composer_inner,
        },
        transcript_scroll_y: transcript_scroll_y_usize,
        rendered_lines,
        rendered_meta,
        settings_modal_hit_map,
        side_question_modal_hit_map,
        queued_strip_hit_map,
        split_rendered_panes: None,
        split_terminal_sizes: Vec::new(),
        split_agent_max_scrolls: Vec::new(),
        cursor_pos,
    }
}

fn finalize_screen_link_overlay(
    state: &AppState,
    mut link_runs: Vec<crate::terminal::ScreenLinkRun>,
    occluded_rects: &[Rect],
    side_question_hit_map: Option<&SideQuestionModalHitMap>,
) {
    let Some(overlay) = state.interaction.screen_link_overlay.as_ref() else {
        return;
    };
    if let Some(hm) = side_question_hit_map {
        screen_links::clip_runs_against_rect(&mut link_runs, hm.popup_area);
        link_runs.extend(screen_links::collect_screen_link_runs_from_meta(
            hm.body_area,
            hm.scroll_y as usize,
            &hm.rendered_meta,
        ));
    } else if state.has_active_modal() || state.is_palette_active() {
        link_runs.clear();
    } else {
        for &rect in occluded_rects {
            screen_links::clip_runs_against_rect(&mut link_runs, rect);
        }
    }
    screen_links::sync_screen_link_overlay(Some(overlay), link_runs);
}

#[allow(clippy::too_many_arguments)]
fn render_active_modal_overlay(
    f: &mut Frame,
    state: &AppState,
    theme: &ThemePalette,
    truecolor: bool,
    home_dir: Option<&str>,
    rendered_help_scroll: &mut u16,
    help_max_scroll: &mut u16,
    rendered_permission_scroll: &mut u16,
    permission_max_scroll: &mut u16,
) -> (Option<SettingsModalHitMap>, Option<SideQuestionModalHitMap>) {
    let mut settings_modal_hit_map = None;
    let mut side_question_modal_hit_map = None;
    if let Some(urgent) = state.modals.urgent_queue.front() {
        match urgent {
            UrgentModal::Permission(perm) => {
                let extra_count = state.modals.pending_permission_count().saturating_sub(1);
                let (scroll, max_s) = render_permission_modal(
                    f,
                    f.area(),
                    perm,
                    state,
                    extra_count,
                    state.modals.permission_scroll_offset,
                    theme,
                );
                *rendered_permission_scroll = scroll;
                *permission_max_scroll = max_s;
            }
            UrgentModal::ProfileEnterConfirm(pending) => {
                profile_modal::render_profile_enter_confirm_modal(f, f.area(), pending, theme);
            }
            UrgentModal::WorktreeDelete(pending) => {
                render_worktree_delete_modal(f, f.area(), pending, theme);
            }
            UrgentModal::ThreadDelete(pending) => {
                render_thread_delete_modal(f, f.area(), pending, state, theme);
            }
            UrgentModal::ActionConfirm(pending) => {
                render_action_confirm_modal(f, f.area(), pending, theme);
            }
            UrgentModal::QuitConfirm(pending) => {
                render_quit_confirm_modal(f, f.area(), pending, theme);
            }
        }
    } else if let Some(overlay) = state.modals.active.as_ref() {
        match overlay {
            OverlayModal::Palette(_) => {
                palette_modal::render_palette_modal(f, f.area(), state, theme);
            }
            OverlayModal::Settings(picker) => {
                settings_modal_hit_map =
                    render_theme_picker_modal(f, f.area(), picker, state, theme, truecolor);
            }
            OverlayModal::AgentPicker(picker) => {
                render_agent_picker_modal(f, f.area(), picker, state, theme);
            }
            OverlayModal::ProfilePicker(picker) => {
                profile_modal::render_profile_picker_modal(f, f.area(), picker, state, theme);
            }
            OverlayModal::ConfigPicker(picker) => {
                render_config_picker_modal(f, f.area(), picker, theme);
            }
            OverlayModal::SessionPicker(picker) => {
                render_session_picker_modal(f, f.area(), picker, state, theme, home_dir);
            }
            OverlayModal::QuickSwitcher(modal) => {
                render_quick_switcher_modal(f, f.area(), modal, state, theme);
            }
            OverlayModal::PinSlotPicker(picker) => {
                pin_modal::render_pin_slot_picker_modal(f, f.area(), picker, theme);
            }
            OverlayModal::Help(_) => {
                let (scroll, max_s) = render_help_modal(f, f.area(), state, theme);
                *rendered_help_scroll = scroll;
                *help_max_scroll = max_s;
            }
            OverlayModal::SideQuestion(sq) => {
                side_question_modal_hit_map =
                    side_question_modal::render_side_question_modal(f, f.area(), sq, state, theme);
            }
            OverlayModal::RaceLaunch(race_modal) => {
                race_modal::render_race_launch_modal(f, f.area(), race_modal, state, theme);
            }
        }
    }
    (settings_modal_hit_map, side_question_modal_hit_map)
}

#[cfg(test)]
mod tests_composer;

#[cfg(test)]
mod tests_chrome;
