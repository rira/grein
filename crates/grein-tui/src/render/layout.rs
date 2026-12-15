use std::collections::HashMap;
use std::path::Path;

use crate::app::{AppState, FocusedPane, SidebarMode, ThreadItem};
use crate::layout::{compute_layout_with_plan_and_composer_options, ChromeLayout};
use crate::theme::{ThemePalette, ThemePreset};
use crate::ui::tree::TreeNode;
use crate::ui::build_sidebar_tree_layout_from_app;
use super::chrome::display_width;
use super::sidebar_subagents::{subagent_group_row_width, subagent_row_width};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, BorderType, Borders};

pub fn theme_text_fg(theme: &ThemePalette) -> Option<Color> {
    (theme.text != Color::Reset && theme.panel_bg != Color::Reset).then_some(theme.text)
}

pub fn theme_text_style(theme: &ThemePalette) -> Style {
    match theme_text_fg(theme) {
        Some(fg) => Style::default().fg(fg),
        None => Style::default(),
    }
}

fn approx_color_rgb(color: Color) -> Option<(u8, u8, u8)> {
    match color {
        Color::Rgb(r, g, b) => Some((r, g, b)),
        Color::Black => Some((0, 0, 0)),
        Color::Red => Some((170, 0, 0)),
        Color::Green => Some((0, 170, 0)),
        Color::Yellow => Some((170, 85, 0)),
        Color::Blue => Some((0, 0, 170)),
        Color::Magenta => Some((170, 0, 170)),
        Color::Cyan => Some((0, 170, 170)),
        Color::Gray => Some((170, 170, 170)),
        Color::DarkGray => Some((85, 85, 85)),
        Color::LightRed => Some((255, 85, 85)),
        Color::LightGreen => Some((85, 255, 85)),
        Color::LightYellow => Some((255, 255, 85)),
        Color::LightBlue => Some((85, 85, 255)),
        Color::LightMagenta => Some((255, 85, 255)),
        Color::LightCyan => Some((85, 255, 255)),
        Color::White => Some((255, 255, 255)),
        Color::Indexed(idx) => Some(xterm256_to_rgb(idx)),
        Color::Reset => None,
    }
}

fn xterm256_to_rgb(idx: u8) -> (u8, u8, u8) {
    const ANSI16: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (170, 0, 0),
        (0, 170, 0),
        (170, 85, 0),
        (0, 0, 170),
        (170, 0, 170),
        (0, 170, 170),
        (170, 170, 170),
        (85, 85, 85),
        (255, 85, 85),
        (85, 255, 85),
        (255, 255, 85),
        (85, 85, 255),
        (255, 85, 255),
        (85, 255, 255),
        (255, 255, 255),
    ];
    const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];
    if idx < 16 {
        ANSI16[idx as usize]
    } else if idx < 232 {
        let c = idx - 16;
        (CUBE[(c / 36) as usize], CUBE[((c % 36) / 6) as usize], CUBE[(c % 6) as usize])
    } else {
        let v = 8 + (idx - 232) * 10;
        (v, v, v)
    }
}

fn relative_luminance_rgb(r: u8, g: u8, b: u8) -> f64 {
    let channel = |c: u8| {
        let v = f64::from(c) / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
}

fn color_contrast_ratio(a: Color, b: Color) -> Option<f64> {
    let (ar, ag, ab) = approx_color_rgb(a)?;
    let (br, bg, bb) = approx_color_rgb(b)?;
    let la = relative_luminance_rgb(ar, ag, ab);
    let lb = relative_luminance_rgb(br, bg, bb);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    Some((hi + 0.05) / (lo + 0.05))
}

pub(crate) fn contrast_fg_for_bg(bg: Color, theme: &ThemePalette) -> Color {
    let candidates = [
        theme.bg,
        theme.pill_write_fg,
        theme.panel_bg,
        theme.text,
        theme.selection_fg,
    ];
    for candidate in candidates {
        if candidate != Color::Reset
            && candidate != bg
            && color_contrast_ratio(bg, candidate).is_some_and(|cr| cr >= 4.0)
        {
            return candidate;
        }
    }
    let (dark_fallback, light_fallback) = if theme.has_rgb_colors() {
        (Color::Rgb(0x00, 0x00, 0x00), Color::Rgb(0xff, 0xff, 0xff))
    } else {
        (Color::Black, Color::White)
    };
    let dark_cr = color_contrast_ratio(bg, dark_fallback).unwrap_or(0.0);
    let light_cr = color_contrast_ratio(bg, light_fallback).unwrap_or(0.0);
    if dark_cr >= light_cr {
        dark_fallback
    } else {
        light_fallback
    }
}

pub fn border_style(is_focused: bool) -> Style {
    let palette = ThemePalette::from_preset(ThemePreset::TokyoNight);
    themed_border_style(&palette, is_focused)
}

pub(super) fn themed_border_style(theme: &ThemePalette, is_focused: bool) -> Style {
    if is_focused {
        Style::default()
            .fg(theme.border_focused)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(theme.border_unfocused)
            .add_modifier(Modifier::DIM)
    }
}

#[allow(dead_code)]
pub(super) fn right_pane_border_style(
    state: &AppState,
    pane: FocusedPane,
    is_focused: bool,
) -> Style {
    right_pane_border_style_for_slot(state, &state.ui_prefs.theme_palette, pane, None, is_focused)
}

pub(super) fn right_pane_border_style_for_slot(
    state: &AppState,
    theme: &ThemePalette,
    pane: FocusedPane,
    slot_id: Option<crate::split::SlotId>,
    is_focused: bool,
) -> Style {
    let flash_matches = state.dopamine.copy_flash.as_ref().is_some_and(|f| {
        f.border_only
            && match (f.slot_id, slot_id) {
                (Some(target_slot), Some(this_slot)) => target_slot == this_slot,
                (Some(_), None) => false,
                (None, Some(_)) => f.pane == pane && is_focused,
                (None, None) => f.pane == pane,
            }
    });
    if flash_matches {
        Style::default()
            .fg(theme.success)
            .add_modifier(Modifier::BOLD)
    } else {
        themed_border_style(theme, is_focused)
    }
}

pub(super) fn right_pane_selection_colors(
    state: &AppState,
    theme: &ThemePalette,
    pane: FocusedPane,
) -> (Color, Color) {
    if state
        .dopamine
        .copy_flash
        .as_ref()
        .is_some_and(|f| f.pane == pane && !f.border_only)
    {
        let flash_bg = if theme.success != Color::Reset {
            theme.success
        } else if theme.selection_bg != Color::Reset {
            theme.selection_bg
        } else {
            Color::Green
        };
        let flash_fg = contrast_fg_for_bg(flash_bg, theme);
        (flash_bg, flash_fg)
    } else {
        let sel_bg = theme.selection_bg;
        let sel_fg = if theme.selection_fg != Color::Reset && theme.selection_fg != sel_bg {
            theme.selection_fg
        } else if sel_bg == Color::Reset && theme.selection_fg == Color::Reset {
            Color::Reset
        } else {
            contrast_fg_for_bg(sel_bg, theme)
        };
        (sel_bg, sel_fg)
    }
}

pub(crate) fn rounded_block_styled(
    theme: &ThemePalette,
    borders: Borders,
    border_style: Style,
) -> Block<'static> {
    let mut block = Block::default()
        .borders(borders)
        .border_type(BorderType::Rounded)
        .border_style(border_style);
    let mut style = Style::default();
    let mut has_style = false;
    if theme.panel_bg != Color::Reset {
        style = style.bg(theme.panel_bg);
        has_style = true;
    }
    if let Some(text_fg) = theme_text_fg(theme) {
        style = style.fg(text_fg);
        has_style = true;
    }
    if has_style {
        block = block.style(style);
    }
    block
}

pub(crate) fn rounded_block(theme: &ThemePalette, is_focused: bool) -> Block<'static> {
    rounded_block_styled(theme, Borders::ALL, themed_border_style(theme, is_focused))
}

pub(crate) fn rounded_popup_block(
    theme: &ThemePalette,
    title: impl Into<Line<'static>>,
    border_color: Color,
) -> Block<'static> {
    rounded_block_styled(
        theme,
        Borders::ALL,
        Style::default()
            .fg(border_color)
            .add_modifier(Modifier::BOLD),
    )
    .title(title)
}

pub(crate) fn centered_popup_rect(area: Rect, width: u16, height: u16) -> Rect {
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect::new(x, y, width, height)
}

fn sidebar_row_badges_width(
    state: &AppState,
    thread_id: &str,
    thread_item: Option<&ThreadItem>,
    hidden_descendants: usize,
) -> usize {
    let fold_w = if hidden_descendants > 0 {
        display_width(&format!("▸  (+{hidden_descendants})"))
    } else {
        0
    };
    let merged_w = if !state.is_group_thread(thread_id)
        && state.thread_store.thread_meta.get(thread_id).is_some_and(|m| m.merged)
    {
        9
    } else {
        0
    };
    let provider_w = (!state.is_terminal_thread(thread_id) && !state.is_group_thread(thread_id))
        .then(|| {
            state
                .thread_store.thread_meta
                .get(thread_id)
                .and_then(|m| m.agent_provider.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|p| display_width(p) + 3)
        })
        .flatten()
        .unwrap_or(0);
    let profile_w = thread_item
        .and_then(|t| {
            super::profile_modal::format_root_profile_badge(state, t, &state.ui_prefs.theme_palette)
        })
        .map_or(0, |(b, _)| display_width(&b) + 1);
    let pin_w = if state.split.is_pinned(thread_id) {
        3
    } else {
        0
    };
    let unread_w = state.unread_badge_width(thread_id);
    fold_w + merged_w + provider_w + profile_w + pin_w + unread_w
}

fn max_grein_sidebar_row_width(state: &AppState, home_dir: Option<&str>) -> usize {
    let mut max_w = 26usize;
    let thread_by_id: HashMap<&str, &ThreadItem> = state
        .thread_store.threads
        .iter()
        .map(|t| (t.id.as_str(), t))
        .collect();
    if !state.thread_store.tree.nodes.is_empty() {
        let mut root_count = 0usize;
        for (node_idx, node) in state.thread_store.tree.nodes.iter().enumerate() {
            match node {
                TreeNode::Thread(t) => {
                    let depth = state.thread_store.tree.node_depth_at(node_idx);
                    let root_w = if depth == 0 {
                        root_count += 1;
                        if root_count <= 9 { 2 } else { 0 }
                    } else {
                        0
                    };
                    let prefix_w = display_width(state.thread_store.tree.node_prefix_at(node_idx));
                    let item_opt = thread_by_id.get(t.id.as_str()).copied();
                    let title_w = if let Some(item) = item_opt {
                        state.sidebar_row_label_width_with_home(item, depth, home_dir)
                    } else {
                        let synth = ThreadItem {
                            id: t.id.clone(),
                            title: t.title.clone(),
                            custom_name: None,
                            anchors: Vec::new(),
                        };
                        state.sidebar_row_label_width_with_home(&synth, depth, home_dir)
                    };
                    let hidden = state.thread_store.tree_hidden_counts.get(&t.id).copied().unwrap_or(0);
                    let badges_w = sidebar_row_badges_width(state, &t.id, item_opt, hidden);
                    max_w = max_w.max(root_w + prefix_w + title_w + badges_w + 8);
                }
                TreeNode::Subagent {
                    role,
                    agent_type,
                    model,
                    activity,
                    ..
                } => {
                    let prefix = state.thread_store.tree.node_prefix_at(node_idx);
                    max_w = max_w.max(subagent_row_width(
                        prefix,
                        role,
                        agent_type,
                        model.as_deref(),
                        activity.as_deref(),
                    ));
                }
                TreeNode::SubagentGroup {
                    parent_thread_id,
                    hidden_count,
                    is_older_overflow,
                    ..
                } => {
                    let prefix = state.thread_store.tree.node_prefix_at(node_idx);
                    max_w = max_w.max(subagent_group_row_width(
                        prefix,
                        parent_thread_id,
                        *hidden_count,
                        *is_older_overflow,
                        state,
                    ));
                }
                TreeNode::Anchor(_) => {}
            }
        }
    } else {
        let layout = build_sidebar_tree_layout_from_app(state);
        let mut root_count = 0usize;
        for (node_idx, node) in layout.nodes.iter().enumerate() {
            let depth = layout.node_depths.get(node_idx).copied().unwrap_or(0);
            let prefix = layout
                .node_prefixes
                .get(node_idx)
                .map(String::as_str)
                .unwrap_or("");
            match node {
                TreeNode::Thread(t) => {
                    let root_w = if depth == 0 {
                        root_count += 1;
                        if root_count <= 9 { 2 } else { 0 }
                    } else {
                        0
                    };
                    let prefix_w = display_width(prefix);
                    let item_opt = thread_by_id.get(t.id.as_str()).copied();
                    let title_w = if let Some(item) = item_opt {
                        state.sidebar_row_label_width_with_home(item, depth, home_dir)
                    } else {
                        0
                    };
                    let hidden = layout.hidden_counts.get(&t.id).copied().unwrap_or(0);
                    let badges_w = sidebar_row_badges_width(state, &t.id, item_opt, hidden);
                    max_w = max_w.max(root_w + prefix_w + title_w + badges_w + 8);
                }
                TreeNode::Subagent {
                    role,
                    agent_type,
                    model,
                    activity,
                    ..
                } => {
                    max_w = max_w.max(subagent_row_width(
                        prefix,
                        role,
                        agent_type,
                        model.as_deref(),
                        activity.as_deref(),
                    ));
                }
                TreeNode::SubagentGroup {
                    parent_thread_id,
                    hidden_count,
                    is_older_overflow,
                    ..
                } => {
                    max_w = max_w.max(subagent_group_row_width(
                        prefix,
                        parent_thread_id,
                        *hidden_count,
                        *is_older_overflow,
                        state,
                    ));
                }
                TreeNode::Anchor(_) => {}
            }
        }
    }
    max_w + 2
}

fn digit_count(n: usize) -> usize {
    if n < 10 {
        1
    } else {
        n.ilog10() as usize + 1
    }
}

fn worktree_display_label_char_len(entry: &crate::engine_port::WorktreeEntry) -> usize {
    if let Some(branch) = entry
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
    {
        display_width(branch)
    } else if let Some(sha) = entry
        .head_short
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        9 + display_width(sha)
    } else if entry.is_detached {
        13
    } else {
        display_width(
            Path::new(&entry.path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&entry.path),
        )
    }
}

fn entry_matches_sidebar_filter(entry: &crate::engine_port::WorktreeEntry, query_lower: &str) -> bool {
    entry.repo_name.to_ascii_lowercase().contains(query_lower)
        || entry
            .branch
            .as_deref()
            .is_some_and(|b| b.to_ascii_lowercase().contains(query_lower))
        || entry.path.to_ascii_lowercase().contains(query_lower)
        || entry
            .head_short
            .as_deref()
            .is_some_and(|h| h.to_ascii_lowercase().contains(query_lower))
}

fn max_worktree_sidebar_row_width(state: &AppState) -> usize {
    let mut max_w = 26usize;
    if state.worktree_panel.worktrees.is_empty() {
        return max_w + 2;
    }
    // Reserve enough width for the Worktrees footer (" Target: <tag> · R repos · W wt").
    max_w = max_w.max(34);
    let trimmed_q = state.worktree_panel.worktree_filter_query.trim();
    let q_lower = if trimmed_q.is_empty() {
        String::new()
    } else {
        trimmed_q.to_ascii_lowercase()
    };

    let mut idx = 0usize;
    while idx < state.worktree_panel.worktrees.len() {
        let repo_root = &state.worktree_panel.worktrees[idx].repo_root;
        let repo_name = &state.worktree_panel.worktrees[idx].repo_name;
        let mut end = idx + 1;
        while end < state.worktree_panel.worktrees.len() && state.worktree_panel.worktrees[end].repo_root == *repo_root {
            end += 1;
        }
        let group = &state.worktree_panel.worktrees[idx..end];
        let repo_matches = !q_lower.is_empty() && repo_name.to_ascii_lowercase().contains(&q_lower);
        let collapsed = state.worktree_panel.collapsed_worktree_repos.contains(repo_root);
        let mut count = 0usize;
        for entry in group {
            if !q_lower.is_empty() && !repo_matches && !entry_matches_sidebar_filter(entry, &q_lower) {
                continue;
            }
            count += 1;
            if !collapsed {
                let label_w = worktree_display_label_char_len(entry);
                let primary_w = if entry.is_primary { 10 } else { 0 };
                let dirty_w = if entry.dirty_count > 0 {
                    (2 + digit_count(entry.dirty_count)).max(4)
                } else {
                    0
                };
                let diff_w = if entry.added_lines > 0 || entry.deleted_lines > 0 {
                    4 + digit_count(entry.added_lines) + digit_count(entry.deleted_lines)
                } else {
                    0
                };
                let attached_w = if entry.attached_thread_ids.is_empty() {
                    0
                } else {
                    4
                };
                max_w = max_w.max(5 + label_w + primary_w + dirty_w + diff_w + attached_w);
            }
        }
        if count > 0 {
            let header_w = display_width(repo_name) + 3 + digit_count(count) + 4;
            max_w = max_w.max(header_w);
        }
        idx = end;
    }
    max_w + 2
}

pub fn compute_sidebar_width(state: &AppState, total_w: u16) -> u16 {
    compute_sidebar_width_with_home(state, total_w, state.cached_home_dir())
}

pub(super) fn compute_sidebar_width_with_home(
    state: &AppState,
    total_w: u16,
    home_dir: Option<&str>,
) -> u16 {
    if state.ui_prefs.sidebar_hidden || total_w < 20 {
        return 0;
    }
    let max_allowed = total_w.saturating_sub(14).max(1);
    let min_floor = 16u16.min(max_allowed);

    match state.ui_prefs.sidebar_layout.mode {
        SidebarMode::Fixed => {
            let desired = if let Some(pct) = state.ui_prefs.sidebar_layout.fixed_pct {
                ((total_w as u32 * pct as u32) / 100) as u16
            } else {
                state.ui_prefs.sidebar_layout.fixed_cols
            };
            desired.clamp(min_floor, max_allowed)
        }
        SidebarMode::Dynamic => {
            let min_cols = (((total_w as u32 * state.ui_prefs.sidebar_layout.min_pct as u32) / 100) as u16)
                .clamp(min_floor, max_allowed);
            let max_cols = (((total_w as u32 * state.ui_prefs.sidebar_layout.max_pct as u32) / 100) as u16)
                .clamp(min_cols, max_allowed);
            let content_w = match state.worktree_panel.sidebar_view {
                crate::app::SidebarView::Grein => max_grein_sidebar_row_width(state, home_dir),
                crate::app::SidebarView::Worktrees => max_worktree_sidebar_row_width(state),
            }
            .min(u16::MAX as usize) as u16;
            content_w.clamp(min_cols, max_cols)
        }
    }
}

pub fn compute_app_layout(
    state: &AppState,
    area: Rect,
    subagent_rows: u16,
    composer_hidden: bool,
) -> ChromeLayout {
    compute_app_layout_with_home(
        state,
        area,
        subagent_rows,
        composer_hidden,
        state.cached_home_dir(),
    )
}

pub(super) fn compute_app_layout_with_home(
    state: &AppState,
    area: Rect,
    subagent_rows: u16,
    composer_hidden: bool,
    home_dir: Option<&str>,
) -> ChromeLayout {
    let plan_rows = crate::render::checklist::plan_strip_height(state, composer_hidden);
    let composer_extra_rows = u16::from(!composer_hidden && !state.composer.pending_attachments.is_empty());
    let mut layout = compute_layout_with_plan_and_composer_options(
        area,
        subagent_rows,
        plan_rows,
        composer_extra_rows,
        state.ui_prefs.sidebar_hidden,
        composer_hidden,
    );
    if !state.ui_prefs.sidebar_hidden && area.width >= 20 {
        let tree_w =
            compute_sidebar_width_with_home(state, area.width, home_dir).min(area.width.saturating_sub(10));
        let right_w = area.width.saturating_sub(tree_w);
        let right_x = area.x + tree_w;
        layout.tree_area.width = tree_w;
        layout.tree_area.height = layout.status_bar_area.y.saturating_sub(layout.tree_area.y);
        layout.transcript_area.x = right_x;
        layout.transcript_area.width = right_w;
        if let Some(ref mut ps) = layout.plan_strip_area {
            ps.x = right_x;
            ps.width = right_w;
        }
        if !composer_hidden && layout.composer_area.width > 0 {
            layout.composer_area.x = right_x;
            layout.composer_area.width = right_w;
        }
        if let Some(ref mut sa) = layout.subagent_strip_area {
            sa.x = right_x;
            sa.width = right_w;
        }
    }
    layout
}

pub(crate) fn apply_composer_auto_grow(layout: &mut ChromeLayout, visual_line_count: u16) {
    let max_composer_h = layout
        .transcript_area
        .height
        .saturating_add(layout.composer_area.height)
        .saturating_sub(3)
        .max(3);
    let desired_height = (visual_line_count + 2).clamp(3, 10).min(max_composer_h);
    if desired_height > layout.composer_area.height {
        let delta = (desired_height - layout.composer_area.height)
            .min(layout.transcript_area.height.saturating_sub(3));
        if delta > 0 {
            layout.transcript_area.height = layout.transcript_area.height.saturating_sub(delta);
            if let Some(ref mut ps) = layout.plan_strip_area {
                ps.y = ps.y.saturating_sub(delta);
            }
            layout.composer_area.y = layout.composer_area.y.saturating_sub(delta);
            layout.composer_area.height += delta;
        }
    }
}

pub fn render_markdown_lines(markdown: &str) -> Vec<Line<'static>> {
    crate::markdown::render_markdown_lines(markdown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::widgets::Paragraph;
    use ratatui::Terminal;

    #[test]
    fn rounded_block_decouples_text_fg_when_panel_bg_is_reset() {
        let mut theme = ThemePalette::from_preset(ThemePreset::Ansi);
        theme.text = Color::White;
        assert_eq!(theme.panel_bg, Color::Reset);
        assert_eq!(theme_text_fg(&theme), None);

        let mut terminal = Terminal::new(TestBackend::new(10, 4)).unwrap();
        terminal
            .draw(|f| {
                let widget = Paragraph::new("hi").block(rounded_block(&theme, false));
                f.render_widget(widget, Rect::new(0, 0, 10, 4));
            })
            .unwrap();
        let cell = &terminal.backend().buffer()[(1, 1)];
        assert_eq!(cell.symbol(), "h");
        assert_eq!(cell.fg, Color::Reset);
        assert_eq!(cell.bg, Color::Reset);

        let dark = ThemePalette::from_preset(ThemePreset::TokyoNight);
        assert_eq!(theme_text_fg(&dark), Some(dark.text));
        terminal
            .draw(|f| {
                let widget = Paragraph::new("hi").block(rounded_block(&dark, false));
                f.render_widget(widget, Rect::new(0, 0, 10, 4));
            })
            .unwrap();
        let dark_cell = &terminal.backend().buffer()[(1, 1)];
        assert_eq!(dark_cell.symbol(), "h");
        assert_eq!(dark_cell.fg, dark.text);
        assert_eq!(dark_cell.bg, dark.panel_bg);
    }

    #[test]
    fn right_pane_selection_colors_returns_reset_when_sel_bg_and_fg_are_reset() {
        let app = AppState::default();
        let mut theme = ThemePalette::from_preset(ThemePreset::Ansi);
        theme.selection_bg = Color::Reset;
        theme.selection_fg = Color::Reset;
        assert_eq!(
            right_pane_selection_colors(&app, &theme, FocusedPane::Transcript),
            (Color::Reset, Color::Reset)
        );
    }
}
