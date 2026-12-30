mod agent_picker;
mod checklist;
mod chrome;
mod chrome_stage;
mod composer;
mod composer_layout;
mod group_pane;
mod help_modal;
mod layout;
pub mod live_phase;
mod modal_dispatch;
mod modals;
mod palette_modal;
pub mod pane_telemetry;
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
pub mod snapshots_pane;
mod split_panes;
mod stage_dispatch;
mod subagent_pane;
mod terminal_pane;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_extra;
#[cfg(test)]
mod tests_race_pane;
#[cfg(test)]
mod tests_snapshots_pane;
#[cfg(test)]
mod tests_subagent_pane;
#[cfg(test)]
mod tests_tower_pane;
#[cfg(test)]
mod tests_trace_pane;
pub mod tower_inbox;
pub mod tower_pane;
pub(crate) mod trace_bars;
pub(crate) mod trace_pane;

pub use checklist::{plan_strip_height, render_plan_strip};
pub(crate) use chrome::format_elapsed_ms;
#[allow(unused_imports)]
pub(crate) use composer::{
    composer_gutter_width, composer_text_width, layout_composer_visual_rows,
    layout_composer_visual_rows_styled, ComposerVisualLayout, ComposerVisualRow,
};
pub use help_modal::{fuzzy_match_positions, HelpEntry};
pub(crate) use layout::apply_composer_auto_grow;
pub(crate) use layout::contrast_fg_for_bg;
pub(crate) use layout::rounded_block;
pub use layout::{
    border_style, compute_app_layout, compute_sidebar_width, render_markdown_lines, theme_text_fg,
    theme_text_style,
};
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
    AppState, FocusedPane, PaneFocus, RaceHitRow, SnapshotHitRow, TranscriptRenderCache,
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
use ratatui::widgets::{Block, Paragraph};
use ratatui::Frame;

use checklist::render_plan_strip_for_thread_with_theme;
use chrome::{render_status_bar_with_theme, render_subagent_strip};
use composer::render_composer_pane;
use layout::{compute_app_layout_for_display_thread, compute_app_layout_with_home};
use modal_dispatch::render_active_modal_overlay;
use queued_strip::render_queued_strip_with_theme;
use sidebar::{render_tree_view_inner_with_theme, selected_tree_thread, TreeRenderResult};
use stage_dispatch::{
    render_single_pane_right_pane, single_pane_overlay_flags, SinglePaneRightContext,
};

fn resolve_runtime_truecolor() -> bool {
    static TRUECOLOR_CACHE: OnceLock<bool> = OnceLock::new();
    let is_interactive_tty = std::io::stdout().is_terminal()
        && !matches!(std::env::var("TERM").ok().as_deref(), Some("dumb"))
        && crossterm::terminal::is_raw_mode_enabled().unwrap_or(false);
    if is_interactive_tty {
        *TRUECOLOR_CACHE.get_or_init(|| {
            let colorterm = std::env::var("COLORTERM").ok();
            let term_program = std::env::var("TERM_PROGRAM").ok();
            let term = std::env::var("TERM").ok();
            let has_kitty = std::env::var_os("KITTY_WINDOW_ID").is_some_and(|v| !v.is_empty());
            let has_ghostty =
                std::env::var_os("GHOSTTY_RESOURCES_DIR").is_some_and(|v| !v.is_empty());
            crate::theme::color_caps::supports_truecolor_from_env(
                colorterm.as_deref(),
                term_program.as_deref(),
                term.as_deref(),
                has_kitty,
                has_ghostty,
            )
        })
    } else {
        true
    }
}

pub fn render_with_color_capability(
    f: &mut Frame,
    state: &AppState,
    capability: crate::terminal::ColorCapability,
) {
    let truecolor = matches!(capability, crate::terminal::ColorCapability::TrueColor);
    render_with_color_support(f, state, truecolor);
}

pub fn render_app_mut_with_color_capability(
    f: &mut Frame,
    state: &mut AppState,
    capability: crate::terminal::ColorCapability,
) {
    let truecolor = matches!(capability, crate::terminal::ColorCapability::TrueColor);
    render_app_mut_with_color_support(f, state, truecolor);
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
    pub tower_modal_rect: Option<Rect>,
    pub race_max_scroll: Option<usize>,
    pub race_scroll_y: usize,
    pub race_hit_map: Vec<RaceHitRow>,
    pub snapshots_max_scroll: Option<usize>,
    pub snapshots_scroll_y: usize,
    pub snapshots_hit_map: Vec<SnapshotHitRow>,
    pub snapshots_diff_max_scroll: Option<usize>,
    pub snapshots_diff_scroll_y: Option<usize>,
    pub snapshots_diff_viewport_height: Option<usize>,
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
    pub split_dividers: Option<Vec<crate::split::SplitDividerHit>>,
    pub split_main_area: Option<Rect>,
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
pub fn render_app_mut_with_color_support(f: &mut Frame, state: &mut AppState, truecolor: bool) {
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
    if !state.is_control_tower_visible() {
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
    } else {
        let _ = render_status_bar_with_theme(
            f,
            status_bar_area,
            state,
            subagent_count,
            effective_search,
            theme,
        );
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
    let display_subagents: Vec<SubagentSnapshot> = state
        .thread_store
        .thread_subagents
        .get(display_thread_id)
        .map(|list| {
            list.iter()
                .filter(|s| s.status == SubagentStatus::Running)
                .cloned()
                .collect()
        })
        .unwrap_or_default();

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
        let tower_modal =
            render_control_tower_modal_overlay(f, state, theme, home_dir, &mut occluded_rects);
        let cursor_pos = if tower_modal.modal_rect.is_some() {
            None
        } else {
            cursor_pos
        };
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
            tower_max_scroll: tower_modal.max_scroll,
            tower_scroll_y: tower_modal.scroll_y,
            tower_hit_map: tower_modal.hit_map,
            tower_modal_rect: tower_modal.modal_rect,
            race_max_scroll: split_out.race_max_scroll,
            race_scroll_y: split_out.race_scroll_y,
            race_hit_map: split_out.race_hit_map,
            snapshots_max_scroll: split_out.snapshots_max_scroll,
            snapshots_scroll_y: split_out.snapshots_scroll_y,
            snapshots_hit_map: split_out.snapshots_hit_map,
            snapshots_diff_max_scroll: split_out.snapshots_diff_max_scroll,
            snapshots_diff_scroll_y: split_out.snapshots_diff_scroll_y,
            snapshots_diff_viewport_height: split_out.snapshots_diff_viewport_height,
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
            split_dividers: Some(split_out.dividers),
            split_main_area: Some(split_out.main_area),
            split_terminal_sizes: split_out.terminal_sizes,
            split_agent_max_scrolls: split_out.agent_max_scrolls,
            cursor_pos,
        };
    }

    let overlay_flags = single_pane_overlay_flags(
        state,
        showing_worktrees_diff,
        active_is_terminal,
        display_is_terminal,
        display_is_group,
    );
    let show_composer = overlay_flags.show_composer;
    let strip_h = if state.ui_prefs.chrome_visibility.show_subagents
        && !overlay_flags.suppress_subagent_strip
    {
        subagent_strip_height(display_subagents.len())
    } else {
        0
    };
    let mut layout = compute_app_layout_for_display_thread(
        state,
        f.area(),
        strip_h,
        !show_composer,
        home_dir,
        display_thread_id,
    );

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
    let composer_focused = show_composer && state.interaction.focused_pane == PaneFocus::Composer;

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

    let right_out = render_single_pane_right_pane(
        f,
        state,
        theme,
        SinglePaneRightContext {
            area: layout.transcript_area,
            display_thread_id,
            preview_title: preview.map(|(_, title)| title),
            is_preview: preview.is_some(),
            display_is_terminal,
            display_is_group,
            tree_focused,
            transcript_focused,
            terminal_focused,
            show_composer,
            showing_worktrees_diff,
            capture_lines,
            truecolor,
            home_dir,
            initial_cwd,
        },
        cache,
    );
    let max_scroll_usize = right_out.max_scroll;
    let transcript_inner_height = right_out.transcript_inner_height;
    let terminal_inner_size = right_out.terminal_inner_size;
    let updated_search = right_out.updated_search;
    let worktree_diff_scroll = right_out.worktree_diff_scroll;
    let worktree_diff_max_scroll = right_out.worktree_diff_max_scroll;
    let subagent_max_scroll = right_out.subagent_max_scroll;
    let trace_max_scroll = right_out.trace_max_scroll;
    let trace_scroll_y = right_out.trace_scroll_y;
    let race_max_scroll = right_out.race_max_scroll;
    let race_scroll_y = right_out.race_scroll_y;
    let race_hit_map = right_out.race_hit_map;
    let snapshots_max_scroll = right_out.snapshots_max_scroll;
    let snapshots_scroll_y = right_out.snapshots_scroll_y;
    let snapshots_hit_map = right_out.snapshots_hit_map;
    let snapshots_diff_max_scroll = right_out.snapshots_diff_max_scroll;
    let snapshots_diff_scroll_y = right_out.snapshots_diff_scroll_y;
    let snapshots_diff_viewport_height = right_out.snapshots_diff_viewport_height;
    let right_inner = right_out.right_inner;
    let transcript_scroll_y_usize = right_out.transcript_scroll_y;
    let rendered_lines = right_out.rendered_lines;
    let rendered_meta = right_out.rendered_meta;
    let link_runs = right_out.link_runs;

    if let Some(plan_area) = layout.plan_strip_area {
        render_plan_strip_for_thread_with_theme(f, plan_area, state, display_thread_id, theme);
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
        render_subagent_strip(f, strip_area, &display_subagents, theme);
    }

    let effective_search = updated_search
        .as_ref()
        .unwrap_or(&state.interaction.transcript_search);
    let active_sa_count = display_subagents.len();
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
    let tower_modal =
        render_control_tower_modal_overlay(f, state, theme, home_dir, &mut occluded_rects);
    let cursor_pos = if tower_modal.modal_rect.is_some() {
        None
    } else {
        cursor_pos
    };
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
        tower_max_scroll: tower_modal.max_scroll,
        tower_scroll_y: tower_modal.scroll_y,
        tower_hit_map: tower_modal.hit_map,
        tower_modal_rect: tower_modal.modal_rect,
        race_max_scroll,
        race_scroll_y,
        race_hit_map,
        snapshots_max_scroll,
        snapshots_scroll_y,
        snapshots_hit_map,
        snapshots_diff_max_scroll,
        snapshots_diff_scroll_y,
        snapshots_diff_viewport_height,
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
        split_dividers: None,
        split_main_area: None,
        split_terminal_sizes: Vec::new(),
        split_agent_max_scrolls: Vec::new(),
        cursor_pos,
    }
}

struct TowerModalRender {
    max_scroll: Option<usize>,
    scroll_y: usize,
    hit_map: Vec<TowerHitRow>,
    modal_rect: Option<Rect>,
}

fn render_control_tower_modal_overlay(
    f: &mut Frame,
    state: &AppState,
    theme: &ThemePalette,
    home_dir: Option<&str>,
    occluded_rects: &mut Vec<Rect>,
) -> TowerModalRender {
    if !state.is_control_tower_visible() {
        return TowerModalRender {
            max_scroll: None,
            scroll_y: 0,
            hit_map: Vec::new(),
            modal_rect: None,
        };
    }
    let Some(ref tower) = state.interaction.control_tower else {
        return TowerModalRender {
            max_scroll: None,
            scroll_y: 0,
            hit_map: Vec::new(),
            modal_rect: None,
        };
    };
    let modal_rect = tower_pane::compute_tower_modal_rect(f.area());
    let pane_focused = !state.has_active_modal() && !state.is_palette_active();
    let tw_res = tower_pane::render_control_tower_pane(
        f,
        modal_rect,
        state,
        theme,
        tower,
        ratatui::widgets::Borders::ALL,
        pane_focused,
        None,
        home_dir,
    );
    occluded_rects.push(modal_rect);
    TowerModalRender {
        max_scroll: Some(tw_res.max_scroll),
        scroll_y: tw_res.scroll_y,
        hit_map: tw_res.hit_map,
        modal_rect: Some(modal_rect),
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

#[cfg(test)]
mod tests_composer;

#[cfg(test)]
mod tests_chrome;
