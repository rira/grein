use crate::app::{
    compute_root_agent_sidebar_labels, is_generic_agent_placeholder, AppState, PaneFocus,
    SidebarView, ThreadDisplayParts, ThreadItem,
};
use crate::theme::ThemePalette;
use crate::ui::tree::{compute_tree_scroll_offset, TreeNode};
use crate::ui::{
    build_sidebar_tree_layout_from_app, compute_ordered_thread_indices, SidebarTreeLayout,
};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use super::chrome::{display_width, truncate_line_spans_to_width, truncate_spans_to_width};
use super::layout::{rounded_block, theme_text_style};
use super::live_phase::resolve_live_thread_phase;

pub(super) fn selected_tree_thread(state: &AppState) -> Option<(&str, &str)> {
    let idx = state.thread_store.tree.selected_index()?;
    if !state.thread_store.tree.nodes.is_empty() {
        match state.thread_store.tree.nodes.get(idx)? {
            TreeNode::Thread(t) => Some((t.id.as_str(), t.title.as_str())),
            TreeNode::Anchor(a) => state
                .thread_store
                .thread_by_id(&a.thread_id)
                .map(|t| (t.id.as_str(), t.title.as_str())),
            TreeNode::Subagent {
                parent_thread_id, ..
            }
            | TreeNode::SubagentGroup {
                parent_thread_id, ..
            } => state
                .thread_store
                .thread_by_id(parent_thread_id)
                .map(|t| (t.id.as_str(), t.title.as_str())),
        }
    } else {
        let ordered = compute_ordered_thread_indices(
            &state.thread_store.threads,
            &state.thread_store.thread_meta,
        );
        let &(thread_idx, _) = ordered.get(idx)?;
        let t = state.thread_store.threads.get(thread_idx)?;
        Some((t.id.as_str(), t.title.as_str()))
    }
}

#[allow(clippy::too_many_arguments)]
fn push_thread_label_spans(
    spans: &mut Vec<Span<'static>>,
    id: &str,
    parts: ThreadDisplayParts,
    depth: usize,
    is_terminal: bool,
    is_group: bool,
    title_style: Style,
    muted_style: Style,
    home_dir: Option<&str>,
    state: &AppState,
) {
    if !is_terminal && !is_group && depth == 0 {
        let labels = compute_root_agent_sidebar_labels(
            &parts,
            state.thread_store.thread_meta.get(id),
            depth,
            home_dir,
        );
        spans.push(Span::styled(labels.primary, title_style));
        if let Some(sec) = labels.secondary_title {
            spans.push(Span::styled(sec, muted_style));
        }
        if let Some(ws) = labels.workspace_suffix {
            spans.push(Span::styled(ws, muted_style));
        }
    } else if let Some(name) = parts.custom_name {
        spans.push(Span::styled(format!("[{name}]"), title_style));
        if is_terminal || (!is_group && !is_generic_agent_placeholder(&parts.auto_label)) {
            spans.push(Span::styled(format!(" {}", parts.auto_label), muted_style));
        }
    } else {
        spans.push(Span::styled(parts.auto_label, title_style));
    }
}

pub(super) fn fit_row_spans_to_width(
    head: Vec<Span<'static>>,
    label: Vec<Span<'static>>,
    tail: Vec<Span<'static>>,
    max_width: Option<usize>,
) -> Line<'static> {
    let Some(budget) = max_width else {
        let mut all = Vec::with_capacity(head.len() + label.len() + tail.len());
        all.extend(head);
        all.extend(label);
        all.extend(tail);
        return Line::from(all);
    };
    let head_w: usize = head.iter().map(|s| display_width(&s.content)).sum();
    let label_w: usize = label.iter().map(|s| display_width(&s.content)).sum();
    let tail_w: usize = tail.iter().map(|s| display_width(&s.content)).sum();
    if head_w + label_w + tail_w <= budget {
        let mut all = Vec::with_capacity(head.len() + label.len() + tail.len());
        all.extend(head);
        all.extend(label);
        all.extend(tail);
        return Line::from(all);
    }
    if budget > head_w + tail_w + 1 {
        let fitted_label = truncate_spans_to_width(label, budget - head_w - tail_w);
        let mut all = Vec::with_capacity(head.len() + fitted_label.len() + tail.len());
        all.extend(head);
        all.extend(fitted_label);
        all.extend(tail);
        return Line::from(all);
    }
    let mut all = Vec::with_capacity(head.len() + label.len() + tail.len());
    all.extend(head);
    all.extend(label);
    all.extend(tail);
    truncate_line_spans_to_width(Line::from(all), budget)
}

#[allow(clippy::too_many_arguments)]
fn render_thread_row(
    id: &str,
    title: &str,
    thread_item: Option<&ThreadItem>,
    depth: usize,
    root_number: Option<usize>,
    prefix: &str,
    hidden_descendants: usize,
    is_selected: bool,
    elide_sidebar: bool,
    max_width: Option<usize>,
    home_dir: Option<&str>,
    theme: &ThemePalette,
    state: &AppState,
) -> Line<'static> {
    let is_active = id == state.thread_store.active_thread_id;
    let is_group = state.is_group_thread(id);
    let is_merged = !is_group
        && state
            .thread_store
            .thread_meta
            .get(id)
            .is_some_and(|m| m.merged);
    let is_terminal = !is_group && state.is_terminal_thread(id);
    let exit_code_opt = state.terminal_exit_code(id);
    let parts = match thread_item {
        Some(item) => state.display_parts_for_item_with_home(item, home_dir, elide_sidebar),
        None => state.display_parts_for_with_home(id, title, home_dir, elide_sidebar),
    };
    let root_badge = if depth == 0 {
        root_number
            .filter(|n| (1..=9).contains(n))
            .map(|n| format!("{n} "))
    } else {
        None
    };
    let phase = (!is_group && !is_terminal).then(|| resolve_live_thread_phase(state, id));
    let glyph_opt = if is_group {
        let arrow = if state.thread_store.collapsed_threads.contains(id) {
            "▸"
        } else {
            "▾"
        };
        Some((arrow, theme.accent))
    } else if is_terminal {
        let color = match exit_code_opt {
            Some(Some(c)) if c != 0 => theme.error,
            Some(_) => theme.muted,
            None => theme.accent,
        };
        Some((">_", color))
    } else {
        phase
            .as_ref()
            .and_then(|p| p.glyph_and_color(theme, depth == 0))
    };
    let exit_badge = exit_code_opt.map(|code_opt| {
        let (label, color) = match code_opt {
            Some(0) => (" ✓ 0".to_string(), theme.muted),
            Some(c) => (format!(" ✗ {c}"), theme.error),
            None => (" ✓ exited".to_string(), theme.muted),
        };
        (label, color)
    });
    let fold_prefix = if !is_group && hidden_descendants > 0 {
        "▸ "
    } else {
        ""
    };
    let fold_badge = (hidden_descendants > 0).then(|| format!(" (+{hidden_descendants})"));
    let provider_badge = (!is_terminal && !is_group)
        .then(|| {
            state
                .thread_store
                .thread_meta
                .get(id)
                .and_then(|m| m.agent_provider.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|p| format!(" [{p}]"))
        })
        .flatten();
    let profile_badge = (depth == 0)
        .then(|| {
            thread_item
                .and_then(|t| super::profile_modal::format_root_profile_badge(state, t, theme))
        })
        .flatten();
    let is_pinned = state.split.is_pinned(id);

    if is_selected {
        let bg = theme.selection_bg;
        let sel_title = Style::default()
            .fg(theme.selection_fg)
            .bg(bg)
            .add_modifier(Modifier::BOLD);
        let sel_muted = Style::default().fg(theme.muted).bg(bg);
        let mut spans = vec![
            Span::styled("▌", Style::default().fg(theme.selection_bar).bg(bg)),
            Span::styled(prefix.to_string(), sel_muted),
        ];
        if let Some(num) = root_badge {
            spans.push(Span::styled(num, sel_muted.add_modifier(Modifier::DIM)));
        }
        if !fold_prefix.is_empty() {
            spans.push(Span::styled(
                fold_prefix,
                Style::default()
                    .fg(theme.accent)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if let Some((glyph, glyph_color)) = glyph_opt {
            spans.push(Span::styled(
                format!("{glyph} "),
                Style::default().fg(glyph_color).bg(bg),
            ));
        }
        let mut label_spans = Vec::new();
        push_thread_label_spans(
            &mut label_spans,
            id,
            parts,
            depth,
            is_terminal,
            is_group,
            sel_title,
            sel_muted,
            home_dir,
            state,
        );
        let mut tail_spans = Vec::new();
        if let Some(badge) = fold_badge {
            tail_spans.push(Span::styled(badge, sel_muted));
        }
        if let Some((badge, color)) = exit_badge {
            tail_spans.push(Span::styled(badge, Style::default().fg(color).bg(bg)));
        }
        if is_merged {
            tail_spans.push(Span::styled(" [joined]", sel_muted));
        }
        if let Some(badge) = provider_badge {
            tail_spans.push(Span::styled(badge, sel_muted));
        }
        if let Some((badge, color)) = profile_badge {
            tail_spans.push(Span::styled(
                format!(" {badge}"),
                Style::default()
                    .fg(color)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if is_pinned {
            tail_spans.push(Span::styled(
                " 📌",
                Style::default().fg(theme.accent).bg(bg),
            ));
        }
        if let Some(span) = state.unread_badge_span(id, Some(bg)) {
            tail_spans.push(span);
        }
        if let Some((cue_text, cue_color)) = phase.as_ref().and_then(|p| p.sidebar_cue(theme)) {
            let head_w: usize = spans.iter().map(|s| display_width(&s.content)).sum();
            let label_w: usize = label_spans.iter().map(|s| display_width(&s.content)).sum();
            let tail_w: usize = tail_spans.iter().map(|s| display_width(&s.content)).sum();
            let cue_w = display_width(&cue_text);
            let fits =
                max_width.is_none_or(|budget| head_w + label_w + tail_w + cue_w + 2 <= budget);
            if fits {
                tail_spans.push(Span::styled(
                    cue_text,
                    Style::default().fg(cue_color).bg(bg),
                ));
            }
        }
        fit_row_spans_to_width(spans, label_spans, tail_spans, max_width)
    } else {
        let title_style = if is_active {
            Style::default()
                .fg(theme.user_accent)
                .add_modifier(Modifier::BOLD)
        } else {
            theme_text_style(theme).add_modifier(Modifier::BOLD)
        };
        let muted_style = Style::default().fg(theme.muted);
        let mut spans = vec![
            Span::raw(" "),
            Span::styled(prefix.to_string(), muted_style),
        ];
        if let Some(num) = root_badge {
            spans.push(Span::styled(num, muted_style.add_modifier(Modifier::DIM)));
        }
        if !fold_prefix.is_empty() {
            spans.push(Span::styled(
                fold_prefix,
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        if let Some((glyph, glyph_color)) = glyph_opt {
            spans.push(Span::styled(
                format!("{glyph} "),
                Style::default().fg(glyph_color),
            ));
        }
        let mut label_spans = Vec::new();
        push_thread_label_spans(
            &mut label_spans,
            id,
            parts,
            depth,
            is_terminal,
            is_group,
            title_style,
            muted_style,
            home_dir,
            state,
        );
        let mut tail_spans = Vec::new();
        if let Some(badge) = fold_badge {
            tail_spans.push(Span::styled(badge, muted_style));
        }
        if let Some((badge, color)) = exit_badge {
            tail_spans.push(Span::styled(badge, Style::default().fg(color)));
        }
        if is_merged {
            tail_spans.push(Span::styled(" [joined]", muted_style));
        }
        if let Some(badge) = provider_badge {
            tail_spans.push(Span::styled(badge, muted_style));
        }
        if let Some((badge, color)) = profile_badge {
            tail_spans.push(Span::styled(
                format!(" {badge}"),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ));
        }
        if is_pinned {
            tail_spans.push(Span::styled(" 📌", Style::default().fg(theme.accent)));
        }
        if let Some(span) = state.unread_badge_span(id, None) {
            tail_spans.push(span);
        }
        if let Some((cue_text, cue_color)) = phase.as_ref().and_then(|p| p.sidebar_cue(theme)) {
            let head_w: usize = spans.iter().map(|s| display_width(&s.content)).sum();
            let label_w: usize = label_spans.iter().map(|s| display_width(&s.content)).sum();
            let tail_w: usize = tail_spans.iter().map(|s| display_width(&s.content)).sum();
            let cue_w = display_width(&cue_text);
            let fits =
                max_width.is_none_or(|budget| head_w + label_w + tail_w + cue_w + 2 <= budget);
            if fits {
                tail_spans.push(Span::styled(cue_text, Style::default().fg(cue_color)));
            }
        }
        fit_row_spans_to_width(spans, label_spans, tail_spans, max_width)
    }
}

use super::sidebar_subagents::{
    push_subagent_group_row, push_subagent_row, SubagentGroupRowParams, SubagentRowParams,
};
use super::sidebar_worktrees::{
    render_sidebar_bottom_panel, render_sidebar_title, render_worktrees_view,
};

pub fn render_tree_view(f: &mut Frame, area: Rect, state: &AppState) {
    let _ = render_tree_view_inner(f, area, state);
}

pub(super) struct TreeRenderResult {
    pub(super) tree_scroll: u16,
    pub(super) worktree_scroll: usize,
    pub(super) cursor_pos: Option<Position>,
    pub(super) overflow_line: Option<(u16, u16, Line<'static>)>,
    pub(super) tree_inner: Option<Rect>,
}

#[allow(clippy::too_many_arguments)]
fn push_thread_row(
    lines: &mut Vec<Line<'static>>,
    selected_line_idx: &mut Option<usize>,
    selected_full_line: &mut Option<Line<'static>>,
    id: &str,
    title: &str,
    thread_item: Option<&ThreadItem>,
    depth: usize,
    root_number: Option<usize>,
    prefix: &str,
    hidden_descendants: usize,
    is_selected: bool,
    max_row_width: Option<usize>,
    home_dir: Option<&str>,
    theme: &ThemePalette,
    state: &AppState,
) {
    if is_selected {
        *selected_line_idx = Some(lines.len());
        if state.ui_prefs.sidebar_layout.overflow {
            *selected_full_line = Some(render_thread_row(
                id,
                title,
                thread_item,
                depth,
                root_number,
                prefix,
                hidden_descendants,
                true,
                false,
                None,
                home_dir,
                theme,
                state,
            ));
        }
    }
    lines.push(render_thread_row(
        id,
        title,
        thread_item,
        depth,
        root_number,
        prefix,
        hidden_descendants,
        is_selected,
        true,
        max_row_width,
        home_dir,
        theme,
        state,
    ));
}

pub(super) fn render_tree_view_inner(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
) -> TreeRenderResult {
    render_tree_view_inner_with_theme(
        f,
        area,
        state,
        &state.ui_prefs.theme_palette,
        state.cached_home_dir(),
    )
}

pub(super) fn render_tree_view_inner_with_theme(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &ThemePalette,
    home_dir: Option<&str>,
) -> TreeRenderResult {
    let tree_focused = state.interaction.focused_pane == PaneFocus::Tree;

    if state.worktree_panel.sidebar_view == SidebarView::Worktrees {
        return render_worktrees_view(f, area, state, tree_focused, home_dir, theme);
    }

    let max_row_width = area
        .width
        .checked_sub(2)
        .filter(|&w| w > 0)
        .map(usize::from);
    let mut lines = Vec::new();
    let selected = state.thread_store.tree.selected_index();
    let mut selected_line_idx: Option<usize> = None;
    let mut selected_full_line: Option<Line<'static>> = None;

    if !state.thread_store.tree.nodes.is_empty() {
        let fallback_layout: Option<SidebarTreeLayout> = if state
            .thread_store
            .tree
            .prefixes
            .is_empty()
            && !state.thread_store.threads.is_empty()
        {
            Some(build_sidebar_tree_layout_from_app(state))
        } else {
            None
        };

        let mut root_count = 0usize;
        for (node_idx, node) in state.thread_store.tree.nodes.iter().enumerate() {
            let is_selected = selected == Some(node_idx);
            match node {
                TreeNode::Thread(t) => {
                    let (depth, prefix, hidden_descendants) =
                        if let Some(ref layout) = fallback_layout {
                            (
                                layout.thread_depths.get(&t.id).copied().unwrap_or_else(|| {
                                    state.thread_store.tree.node_depth_at(node_idx)
                                }),
                                layout
                                    .thread_prefixes
                                    .get(&t.id)
                                    .map(String::as_str)
                                    .unwrap_or_else(|| {
                                        state.thread_store.tree.node_prefix_at(node_idx)
                                    }),
                                layout.hidden_counts.get(&t.id).copied().unwrap_or(0),
                            )
                        } else {
                            (
                                state.thread_store.tree.node_depth_at(node_idx),
                                state.thread_store.tree.node_prefix_at(node_idx),
                                state
                                    .thread_store
                                    .tree_hidden_counts
                                    .get(&t.id)
                                    .copied()
                                    .unwrap_or(0),
                            )
                        };
                    let root_number = if depth == 0 {
                        root_count += 1;
                        (root_count <= 9).then_some(root_count)
                    } else {
                        None
                    };
                    let item = state.thread_store.thread_by_id(&t.id);
                    push_thread_row(
                        &mut lines,
                        &mut selected_line_idx,
                        &mut selected_full_line,
                        &t.id,
                        &t.title,
                        item,
                        depth,
                        root_number,
                        prefix,
                        hidden_descendants,
                        is_selected,
                        max_row_width,
                        home_dir,
                        theme,
                        state,
                    );
                }
                TreeNode::Subagent {
                    parent_thread_id,
                    subagent_id,
                    role,
                    agent_type,
                    model,
                    activity,
                    status,
                    ..
                } => {
                    let prefix = fallback_layout
                        .as_ref()
                        .and_then(|l| l.node_prefixes.get(node_idx).map(String::as_str))
                        .unwrap_or_else(|| state.thread_store.tree.node_prefix_at(node_idx));
                    push_subagent_row(
                        &mut lines,
                        &mut selected_line_idx,
                        &mut selected_full_line,
                        SubagentRowParams {
                            parent_thread_id,
                            subagent_id,
                            role,
                            agent_type,
                            model: model.as_deref(),
                            activity: activity.as_deref(),
                            status: *status,
                            prefix,
                            is_selected,
                            max_width: max_row_width,
                        },
                        theme,
                        state,
                    );
                }
                TreeNode::SubagentGroup {
                    parent_thread_id,
                    hidden_count,
                    is_older_overflow,
                    ..
                } => {
                    let prefix = fallback_layout
                        .as_ref()
                        .and_then(|l| l.node_prefixes.get(node_idx).map(String::as_str))
                        .unwrap_or_else(|| state.thread_store.tree.node_prefix_at(node_idx));
                    push_subagent_group_row(
                        &mut lines,
                        &mut selected_line_idx,
                        &mut selected_full_line,
                        SubagentGroupRowParams {
                            parent_thread_id,
                            hidden_count: *hidden_count,
                            is_older_overflow: *is_older_overflow,
                            prefix,
                            is_selected,
                            max_width: max_row_width,
                        },
                        theme,
                        state,
                    );
                }
                TreeNode::Anchor(_) => {}
            }
        }
    } else if !state.thread_store.threads.is_empty() {
        let layout = build_sidebar_tree_layout_from_app(state);
        let mut root_count = 0usize;
        for (row_idx, node) in layout.nodes.iter().enumerate() {
            let is_selected = selected == Some(row_idx);
            let depth = layout.node_depths.get(row_idx).copied().unwrap_or(0);
            let prefix = layout
                .node_prefixes
                .get(row_idx)
                .map(String::as_str)
                .unwrap_or("");
            match node {
                TreeNode::Thread(t) => {
                    let hidden_descendants = layout.hidden_counts.get(&t.id).copied().unwrap_or(0);
                    let root_number = if depth == 0 {
                        root_count += 1;
                        (root_count <= 9).then_some(root_count)
                    } else {
                        None
                    };
                    let item = state.thread_store.thread_by_id(&t.id);
                    push_thread_row(
                        &mut lines,
                        &mut selected_line_idx,
                        &mut selected_full_line,
                        &t.id,
                        &t.title,
                        item,
                        depth,
                        root_number,
                        prefix,
                        hidden_descendants,
                        is_selected,
                        max_row_width,
                        home_dir,
                        theme,
                        state,
                    );
                }
                TreeNode::Subagent {
                    parent_thread_id,
                    subagent_id,
                    role,
                    agent_type,
                    model,
                    activity,
                    status,
                    ..
                } => {
                    push_subagent_row(
                        &mut lines,
                        &mut selected_line_idx,
                        &mut selected_full_line,
                        SubagentRowParams {
                            parent_thread_id,
                            subagent_id,
                            role,
                            agent_type,
                            model: model.as_deref(),
                            activity: activity.as_deref(),
                            status: *status,
                            prefix,
                            is_selected,
                            max_width: max_row_width,
                        },
                        theme,
                        state,
                    );
                }
                TreeNode::SubagentGroup {
                    parent_thread_id,
                    hidden_count,
                    is_older_overflow,
                    ..
                } => {
                    push_subagent_group_row(
                        &mut lines,
                        &mut selected_line_idx,
                        &mut selected_full_line,
                        SubagentGroupRowParams {
                            parent_thread_id,
                            hidden_count: *hidden_count,
                            is_older_overflow: *is_older_overflow,
                            prefix,
                            is_selected,
                            max_width: max_row_width,
                        },
                        theme,
                        state,
                    );
                }
                TreeNode::Anchor(_) => {}
            }
        }
    }

    let block = rounded_block(theme, tree_focused).title(render_sidebar_title(state, theme));
    let inner = block.inner(area);
    f.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return TreeRenderResult {
            tree_scroll: state.thread_store.tree.scroll_offset,
            worktree_scroll: state.worktree_panel.worktree_scroll_offset,
            cursor_pos: None,
            overflow_line: None,
            tree_inner: None,
        };
    }

    let (bottom_h, cursor_pos) =
        render_sidebar_bottom_panel(f, inner, state, tree_focused, home_dir, theme);
    let list_area = Rect::new(
        inner.x,
        inner.y,
        inner.width,
        inner.height.saturating_sub(bottom_h),
    );
    let scroll_offset = compute_tree_scroll_offset(
        state.thread_store.tree.scroll_offset,
        selected_line_idx,
        lines.len(),
        list_area.height,
    );
    let overflow_line = if state.ui_prefs.sidebar_layout.overflow {
        selected_line_idx.and_then(|sel_idx| {
            if sel_idx < scroll_offset as usize {
                return None;
            }
            let rel_y = (sel_idx - scroll_offset as usize) as u16;
            if rel_y >= list_area.height {
                return None;
            }
            let line = selected_full_line.as_ref().or_else(|| lines.get(sel_idx))?;
            (line.width() > list_area.width as usize)
                .then(|| (list_area.x, list_area.y + rel_y, line.clone()))
        })
    } else {
        None
    };

    if list_area.height > 0 {
        f.render_widget(Paragraph::new(lines).scroll((scroll_offset, 0)), list_area);
    }
    TreeRenderResult {
        tree_scroll: scroll_offset,
        worktree_scroll: state.worktree_panel.worktree_scroll_offset,
        cursor_pos,
        overflow_line,
        tree_inner: (list_area.width > 0 && list_area.height > 0).then_some(list_area),
    }
}
