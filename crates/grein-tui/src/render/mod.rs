mod agent_picker;
mod checklist;
mod chrome;
mod composer;
mod group_pane;
mod help_modal;
mod layout;
mod modals;
pub mod pane_telemetry;
mod palette_modal;
mod panes;
mod permission_modal;
mod pin_modal;
mod profile_modal;
pub mod quick_switcher_modal;
mod session_picker;
mod settings_modal;
mod sidebar;
mod slash_popup;
mod split_panes;
#[cfg(test)]
mod tests;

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
pub use layout::{border_style, compute_app_layout, compute_sidebar_width, render_markdown_lines};
pub use panes::{build_transcript_wrapped_lines, build_transcript_wrapped_lines_with_meta};
pub(crate) use profile_modal::badge_tone_color;
pub use settings_modal::SettingsModalHitMap;
pub use sidebar::render_tree_view;

use std::io::IsTerminal;
use std::sync::{Arc, OnceLock};

use crate::app::{AppState, FocusedPane, PaneFocus, SidebarView, TranscriptRenderCache};
use crate::engine_port::SubagentSnapshot;
use crate::layout::subagent_strip_height;
use crate::markdown::LineMeta;
use crate::search::TranscriptSearchState;
use crate::selection::PaneRects;
use crate::split::SplitPaneHit;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;

use agent_picker::render_agent_picker_modal;
use chrome::{render_status_bar, render_subagent_strip};
use composer::render_composer_pane;
use group_pane::render_group_pane;
use help_modal::render_help_modal;
use layout::compute_app_layout_with_home;
use modals::{
    render_config_picker_modal, render_quit_confirm_modal, render_theme_picker_modal,
    render_thread_delete_modal, render_worktree_delete_modal,
};
use panes::{render_agent_transcript_pane, render_terminal_pane, render_worktree_diff_pane};
use permission_modal::render_permission_modal;
use quick_switcher_modal::render_quick_switcher_modal;
use session_picker::render_session_picker_modal;
use sidebar::{render_tree_view_inner_with_home, selected_tree_thread, TreeRenderResult};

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

/// Renders the application state into the terminal frame with explicit color support control.
pub fn render_with_color_support(f: &mut Frame, state: &AppState, truecolor: bool) {
    if truecolor {
        let _ = render_app_inner(f, state, false, true, None);
    } else {
        let mut adapted = state.clone();
        adapted.theme_palette = state.theme_palette.adapt_for_color_support(false);
        let _ = render_app_inner(f, &adapted, false, false, None);
    }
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

struct RenderMetrics {
    thread_id: String,
    max_scroll: u16,
    tree_scroll: u16,
    worktree_scroll: usize,
    worktree_diff_scroll: u16,
    worktree_diff_max_scroll: u16,
    transcript_inner_height: u16,
    composer_scroll_y: u16,
    composer_inner_width: u16,
    help_scroll_offset: u16,
    help_max_scroll: u16,
    permission_scroll_offset: u16,
    permission_max_scroll: u16,
    frame_area: Rect,
    terminal_inner_size: Option<(u16, u16)>,
    display_is_preview: bool,
    updated_search: Option<TranscriptSearchState>,
    pane_rects: PaneRects,
    transcript_scroll_y: usize,
    rendered_lines: Arc<Vec<Line<'static>>>,
    rendered_meta: Arc<Vec<LineMeta>>,
    settings_modal_hit_map: Option<SettingsModalHitMap>,
    split_rendered_panes: Option<Vec<SplitPaneHit>>,
    split_terminal_sizes: Vec<(String, u16, u16)>,
    split_agent_max_scrolls: Vec<(String, u16)>,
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
    struct PaletteRestore<'a> {
        state: &'a mut AppState,
        original: Option<crate::theme::ThemePalette>,
    }

    impl Drop for PaletteRestore<'_> {
        fn drop(&mut self) {
            if let Some(orig) = self.original.take() {
                self.state.theme_palette = orig;
            }
        }
    }

    let mut cache = std::mem::take(&mut state.render_cache);
    let restore = PaletteRestore {
        original: (!truecolor).then(|| {
            let adapted = state.theme_palette.adapt_for_color_support(false);
            std::mem::replace(&mut state.theme_palette, adapted)
        }),
        state,
    };
    let metrics = render_app_inner(f, restore.state, true, truecolor, Some(&mut cache));
    drop(restore);
    state.render_cache = cache;
    state
        .transcript_viewport_mut(&metrics.thread_id)
        .set_max_scroll(metrics.max_scroll as usize);
    state.tree.scroll_offset = metrics.tree_scroll;
    state.worktree_scroll_offset = metrics.worktree_scroll;
    state.worktree_diff_scroll = metrics.worktree_diff_scroll;
    state.worktree_diff_max_scroll = metrics.worktree_diff_max_scroll;
    state.transcript_viewport_height = metrics.transcript_inner_height;
    state.composer_scroll_y = metrics.composer_scroll_y;
    state.last_composer_inner_width = metrics.composer_inner_width;
    state.last_frame_area = Some(metrics.frame_area);
    state.pane_rects = metrics.pane_rects;
    state.last_transcript_scroll_y = metrics.transcript_scroll_y;
    state.last_rendered_lines = metrics.rendered_lines;
    state.last_rendered_meta = metrics.rendered_meta;
    state.settings_modal_hit_map = metrics.settings_modal_hit_map;
    if let Some(split_panes) = metrics.split_rendered_panes {
        state.split.rendered_panes = split_panes;
        for (tid, max_s) in metrics.split_agent_max_scrolls {
            state
                .transcript_viewport_mut(&tid)
                .set_max_scroll(max_s as usize);
        }
        crate::runner::split_pty::sync_rendered_split_pty_sizes(
            state,
            &metrics.split_terminal_sizes,
        );
        if let Some((rows, cols)) = metrics.terminal_inner_size {
            if rows >= 1 && cols >= 1 {
                state.terminal_pane_size = (rows, cols);
            }
        }
    } else {
        state.split.rendered_panes.clear();
        if let Some((rows, cols)) = metrics.terminal_inner_size {
            if rows >= 1 && cols >= 1 {
                state.terminal_pane_size = (rows, cols);
                if !metrics.display_is_preview && state.active_is_terminal() {
                    let active_id = state.active_thread_id.clone();
                    crate::runner::split_pty::queue_pty_resize_if_changed(
                        state, &active_id, rows, cols,
                    );
                }
            }
        }
    }
    if let Some(updated_search) = metrics.updated_search {
        state.transcript_search = updated_search;
    }
    if state.show_help_modal {
        state.help_scroll_offset = metrics.help_scroll_offset;
        state.help_max_scroll = metrics.help_max_scroll;
    } else {
        state.help_max_scroll = 0;
    }
    if state.pending_permission.is_some() {
        state.permission_scroll_offset = metrics.permission_scroll_offset;
        state.permission_max_scroll = metrics.permission_max_scroll;
    } else {
        state.permission_scroll_offset = 0;
        state.permission_max_scroll = 0;
    }
}

fn render_app_inner(
    f: &mut Frame,
    state: &AppState,
    capture_lines: bool,
    truecolor: bool,
    cache: Option<&mut TranscriptRenderCache>,
) -> RenderMetrics {
    let theme = &state.theme_palette;
    if theme.bg != Color::Reset {
        f.render_widget(
            Block::default().style(Style::default().bg(theme.bg)),
            f.area(),
        );
    }

    let home_os = std::env::var_os("HOME");
    let home_dir = home_os.as_deref().and_then(|s| s.to_str());
    let active_id = state.active_thread_id();
    let active_is_terminal = state.is_terminal_thread(active_id);
    let tree_focused = state.active_focus == PaneFocus::Tree
        || state.focused_pane == PaneFocus::Tree
        || state.focus == PaneFocus::Tree;
    let showing_worktrees_diff =
        tree_focused && !state.sidebar_hidden && state.sidebar_view == SidebarView::Worktrees;
    let preview =
        if tree_focused && !state.sidebar_hidden && state.sidebar_view == SidebarView::Grein {
            selected_tree_thread(state).filter(|(sel_id, _)| {
                if state.split.is_split() {
                    !state.split.is_pinned(sel_id)
                        && state.split.active_stage.as_deref() != Some(*sel_id)
                        && !(state.split.active_stage.is_none() && state.is_group_thread(sel_id))
                } else {
                    *sel_id != active_id
                }
            })
        } else {
            None
        };
    let display_thread_id = preview.map(|(id, _)| id).unwrap_or(active_id);
    let display_is_terminal = state.is_terminal_thread(display_thread_id);
    let display_is_group = state.is_group_thread(display_thread_id);
    let active_subagents: &[SubagentSnapshot] = state
        .thread_subagents
        .get(active_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    if state.split.is_split() {
        let layout = compute_app_layout_with_home(state, f.area(), 0, true, home_dir);
        let tree_result = if state.sidebar_hidden || layout.tree_area.width == 0 {
            TreeRenderResult {
                tree_scroll: state.tree.scroll_offset,
                worktree_scroll: state.worktree_scroll_offset,
                cursor_pos: None,
                overflow_line: None,
                tree_inner: None,
            }
        } else {
            render_tree_view_inner_with_home(f, layout.tree_area, state, home_dir)
        };
        let split_out = split_panes::render_split_workspace(
            f,
            layout.transcript_area,
            state,
            tree_focused,
            showing_worktrees_diff,
            preview,
            capture_lines,
            truecolor,
            cache,
        );
        if tree_focused
            && !state.sidebar_hidden
            && !state.has_active_modal()
            && !state.palette_active
            && state.rename_prompt.is_none()
            && state.sidebar_layout.overflow
        {
            if let Some((ov_x, ov_y, ov_line)) = tree_result.overflow_line {
                let max_x = f.area().x + f.area().width;
                let avail_w = max_x.saturating_sub(ov_x);
                let desired_w = (ov_line.width() as u16 + 1).min(avail_w);
                if desired_w > 0 && ov_y < f.area().y + f.area().height {
                    let ov_area = Rect::new(ov_x, ov_y, desired_w, 1);
                    f.render_widget(
                        Paragraph::new(ov_line).style(Style::default().bg(theme.selection_bg)),
                        ov_area,
                    );
                }
            }
        }
        let effective_search = split_out
            .updated_search
            .as_ref()
            .unwrap_or(&state.transcript_search);
        render_status_bar(
            f,
            layout.status_bar_area,
            state,
            active_subagents.len(),
            effective_search,
        );
        if effective_search.editing
            && !state.has_active_modal()
            && layout.status_bar_area.width > 1
            && layout.status_bar_area.height > 0
        {
            let query_w = Span::raw(&effective_search.query).width() as u16;
            let pill_w = if tree_focused {
                match state.sidebar_view {
                    SidebarView::Grein => 17u16,
                    SidebarView::Worktrees => 21u16,
                }
            } else {
                16u16
            };
            let extra_w = profile_modal::status_bar_prefix_extra_width(state);
            let cursor_x = layout.status_bar_area.x
                + (pill_w + extra_w + 1 + query_w)
                    .min(layout.status_bar_area.width.saturating_sub(1));
            f.set_cursor_position(Position::new(cursor_x, layout.status_bar_area.y));
        } else if let Some(filter_pos) = tree_result.cursor_pos {
            if !state.has_active_modal() {
                f.set_cursor_position(filter_pos);
            }
        }
        let mut rendered_help_scroll = state.help_scroll_offset;
        let mut help_max_scroll = state.help_max_scroll;
        let mut rendered_permission_scroll = state.permission_scroll_offset;
        let mut permission_max_scroll = state.permission_max_scroll;
        let settings_modal_hit_map = render_active_modal_overlay(
            f,
            state,
            &mut rendered_help_scroll,
            &mut help_max_scroll,
            &mut rendered_permission_scroll,
            &mut permission_max_scroll,
        );
        let terminal_inner_size = split_out
            .terminal_sizes
            .iter()
            .find(|(tid, _, _)| tid == active_id)
            .or_else(|| split_out.terminal_sizes.first())
            .map(|(_, r, c)| (*r, *c));
        return RenderMetrics {
            thread_id: split_out.primary_thread_id,
            max_scroll: split_out.primary_max_scroll,
            tree_scroll: tree_result.tree_scroll,
            worktree_scroll: tree_result.worktree_scroll,
            worktree_diff_scroll: split_out.worktree_diff_scroll,
            worktree_diff_max_scroll: split_out.worktree_diff_max_scroll,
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
            split_rendered_panes: Some(split_out.rendered_panes),
            split_terminal_sizes: split_out.terminal_sizes,
            split_agent_max_scrolls: split_out.agent_max_scrolls,
        };
    }

    let show_composer =
        !active_is_terminal && !display_is_terminal && !display_is_group && !showing_worktrees_diff;
    let strip_h = subagent_strip_height(active_subagents.len());
    let mut layout =
        compute_app_layout_with_home(state, f.area(), strip_h, !show_composer, home_dir);

    let mut composer_inner_width = 0u16;
    let (composer_layout, visual_line_count) = if show_composer && layout.composer_area.height > 0
    {
        composer_inner_width = composer_text_width(layout.composer_area.width);
        let composer_layout = layout_composer_visual_rows_styled(
            &state.input_buffer,
            state.cursor_position,
            Some(composer_inner_width as usize),
            Some(&state.theme_palette),
        );
        let chip_rows = u16::from(!state.pending_attachments.is_empty());
        let visual_line_count = composer_layout.lines.len().max(1) as u16;
        apply_composer_auto_grow(&mut layout, visual_line_count + chip_rows);
        (Some(composer_layout), visual_line_count)
    } else {
        (None, 0)
    };

    let focused = state.focused_pane();
    let transcript_focused = matches!(focused, FocusedPane::Transcript);
    let terminal_focused = state.active_focus == PaneFocus::Terminal
        || state.focused_pane == PaneFocus::Terminal
        || state.focus == PaneFocus::Terminal;
    let composer_focused = show_composer
        && (matches!(focused, FocusedPane::Composer)
            || state.active_focus == PaneFocus::Composer
            || state.focused_pane == PaneFocus::Composer
            || state.focus == PaneFocus::Composer);

    let tree_result = if state.sidebar_hidden || layout.tree_area.width == 0 {
        TreeRenderResult {
            tree_scroll: state.tree.scroll_offset,
            worktree_scroll: state.worktree_scroll_offset,
            cursor_pos: None,
            overflow_line: None,
            tree_inner: None,
        }
    } else {
        render_tree_view_inner_with_home(f, layout.tree_area, state, home_dir)
    };

    let mut max_scroll_u16 = 0u16;
    let mut transcript_inner_height = layout.transcript_area.height.saturating_sub(2);
    let mut terminal_inner_size = None;
    let mut updated_search: Option<TranscriptSearchState> = None;
    let mut worktree_diff_scroll = state.worktree_diff_scroll;
    let mut worktree_diff_max_scroll = state.worktree_diff_max_scroll;
    let right_inner: Option<Rect>;
    let mut transcript_scroll_y_usize = 0usize;
    let mut rendered_lines: Arc<Vec<Line<'static>>> = Arc::new(Vec::new());
    let mut rendered_meta: Arc<Vec<LineMeta>> = Arc::new(Vec::new());

    if showing_worktrees_diff {
        let diff_res =
            render_worktree_diff_pane(f, layout.transcript_area, state, capture_lines);
        worktree_diff_scroll = diff_res.scroll_y;
        worktree_diff_max_scroll = diff_res.max_scroll;
        right_inner = diff_res.inner_rect;
        rendered_lines = diff_res.lines;
        rendered_meta = diff_res.meta;
    } else if display_is_terminal {
        right_inner = render_terminal_pane(
            f,
            layout.transcript_area,
            state,
            display_thread_id,
            preview.map(|(_, title)| title),
            terminal_focused,
        );
        terminal_inner_size = right_inner.map(|r| (r.height, r.width));
    } else if display_is_group {
        right_inner = render_group_pane(
            f,
            layout.transcript_area,
            state,
            display_thread_id,
            preview.is_some(),
            tree_focused,
        );
    } else {
        let transcript_borders = if state.sidebar_hidden {
            Borders::TOP | Borders::BOTTOM
        } else {
            Borders::ALL
        };
        transcript_inner_height = layout.transcript_area.height.saturating_sub(2);
        let t_res = render_agent_transcript_pane(
            f,
            layout.transcript_area,
            state,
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
            cache,
        );
        max_scroll_u16 = t_res.max_scroll;
        right_inner = t_res.inner_rect;
        transcript_scroll_y_usize = t_res.scroll_y;
        updated_search = t_res.updated_search;
        rendered_lines = t_res.lines;
        rendered_meta = t_res.meta;
    }

    if let Some(plan_area) = layout.plan_strip_area {
        render_plan_strip(f, plan_area, state);
    }

    let mut composer_scroll_y = state.composer_scroll_y;
    let mut composer_inner: Option<Rect> = None;
    if let Some(composer_layout) = composer_layout {
        let (c_scroll, c_inner) = render_composer_pane(
            f,
            layout.composer_area,
            state,
            active_id,
            composer_focused,
            composer_layout,
            visual_line_count,
        );
        composer_scroll_y = c_scroll;
        composer_inner = c_inner;
    }

    // 1-row MANAGE hover overflow overlay across sidebar divider (never resizes PTY/layout)
    if tree_focused
        && !state.sidebar_hidden
        && !state.has_active_modal()
        && !state.palette_active
        && state.rename_prompt.is_none()
        && state.sidebar_layout.overflow
    {
        if let Some((ov_x, ov_y, ov_line)) = tree_result.overflow_line {
            let max_x = f.area().x + f.area().width;
            let avail_w = max_x.saturating_sub(ov_x);
            let desired_w = (ov_line.width() as u16 + 1).min(avail_w);
            if desired_w > 0 && ov_y < f.area().y + f.area().height {
                let ov_area = Rect::new(ov_x, ov_y, desired_w, 1);
                f.render_widget(
                    Paragraph::new(ov_line).style(Style::default().bg(theme.selection_bg)),
                    ov_area,
                );
            }
        }
    }

    if let Some(strip_area) = layout.subagent_strip_area {
        render_subagent_strip(f, strip_area, active_subagents, theme);
    }

    let effective_search = updated_search.as_ref().unwrap_or(&state.transcript_search);
    render_status_bar(
        f,
        layout.status_bar_area,
        state,
        active_subagents.len(),
        effective_search,
    );

    if effective_search.editing
        && !state.has_active_modal()
        && layout.status_bar_area.width > 1
        && layout.status_bar_area.height > 0
    {
        let query_w = Span::raw(&effective_search.query).width() as u16;
        let pill_w = if tree_focused {
            match state.sidebar_view {
                SidebarView::Grein => 17u16,
                SidebarView::Worktrees => 21u16,
            }
        } else {
            16u16
        };
        let extra_w = profile_modal::status_bar_prefix_extra_width(state);
        let cursor_x = layout.status_bar_area.x
            + (pill_w + extra_w + 1 + query_w).min(layout.status_bar_area.width.saturating_sub(1));
        f.set_cursor_position(Position::new(cursor_x, layout.status_bar_area.y));
    } else if let Some(filter_pos) = tree_result.cursor_pos {
        if !state.has_active_modal() {
            f.set_cursor_position(filter_pos);
        }
    }

    let mut rendered_help_scroll = state.help_scroll_offset;
    let mut help_max_scroll = state.help_max_scroll;
    let mut rendered_permission_scroll = state.permission_scroll_offset;
    let mut permission_max_scroll = state.permission_max_scroll;
    let settings_modal_hit_map = render_active_modal_overlay(
        f,
        state,
        &mut rendered_help_scroll,
        &mut help_max_scroll,
        &mut rendered_permission_scroll,
        &mut permission_max_scroll,
    );

    RenderMetrics {
        thread_id: display_thread_id.to_string(),
        max_scroll: max_scroll_u16,
        tree_scroll: tree_result.tree_scroll,
        worktree_scroll: tree_result.worktree_scroll,
        worktree_diff_scroll,
        worktree_diff_max_scroll,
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
        split_rendered_panes: None,
        split_terminal_sizes: Vec::new(),
        split_agent_max_scrolls: Vec::new(),
    }
}

fn render_active_modal_overlay(
    f: &mut Frame,
    state: &AppState,
    rendered_help_scroll: &mut u16,
    help_max_scroll: &mut u16,
    rendered_permission_scroll: &mut u16,
    permission_max_scroll: &mut u16,
) -> Option<SettingsModalHitMap> {
    let theme = &state.theme_palette;
    let mut settings_modal_hit_map = None;
    if let Some(ref perm) = state.pending_permission {
        let (scroll, max_s) = render_permission_modal(
            f,
            f.area(),
            perm,
            state.pending_permissions.len(),
            state.permission_scroll_offset,
            theme,
        );
        *rendered_permission_scroll = scroll;
        *permission_max_scroll = max_s;
    } else if let Some(ref pending) = state.pending_profile_enter {
        profile_modal::render_profile_enter_confirm_modal(f, f.area(), pending, theme);
    } else if let Some(ref pending) = state.pending_worktree_delete {
        render_worktree_delete_modal(f, f.area(), pending, theme);
    } else if let Some(ref pending) = state.pending_thread_delete {
        render_thread_delete_modal(f, f.area(), pending, theme);
    } else if let Some(ref pending) = state.pending_quit_confirm {
        render_quit_confirm_modal(f, f.area(), pending, theme);
    } else if state.palette_active {
        palette_modal::render_palette_modal(f, f.area(), state);
    } else if let Some(ref picker) = state.theme_picker {
        settings_modal_hit_map = render_theme_picker_modal(f, f.area(), picker, state);
    } else if let Some(ref picker) = state.agent_picker {
        render_agent_picker_modal(f, f.area(), picker, state);
    } else if let Some(ref picker) = state.profile_picker {
        profile_modal::render_profile_picker_modal(f, f.area(), picker, state);
    } else if let Some(ref picker) = state.config_picker {
        render_config_picker_modal(f, f.area(), picker, theme);
    } else if let Some(ref picker) = state.session_picker {
        render_session_picker_modal(f, f.area(), picker, state);
    } else if let Some(ref modal) = state.quick_switcher {
        render_quick_switcher_modal(f, f.area(), modal, state);
    } else if let Some(ref picker) = state.pin_slot_picker {
        pin_modal::render_pin_slot_picker_modal(f, f.area(), picker, theme);
    } else if state.show_help_modal {
        let (scroll, max_s) = render_help_modal(f, f.area(), state);
        *rendered_help_scroll = scroll;
        *help_max_scroll = max_s;
    }
    settings_modal_hit_map
}
