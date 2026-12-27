use std::collections::BTreeSet;

use crate::app::{worktree_display_label, AppState, SidebarView, WorktreeRow};
use crate::search::clamp_char_boundary;
use crate::theme::ThemePalette;
use crate::ui::tree::compute_tree_scroll_offset;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use super::chrome::{display_width, truncate_line_spans_to_width, truncate_single_line};
use super::layout::{rounded_block, theme_text_style};
use super::sidebar::TreeRenderResult;

pub(super) fn render_sidebar_title(state: &AppState, theme: &ThemePalette) -> Line<'static> {
    let active_style = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let dim_style = Style::default().fg(theme.muted);
    let (grein_style, wt_style) = match state.worktree_panel.sidebar_view {
        SidebarView::Grein => (active_style, dim_style),
        SidebarView::Worktrees => (dim_style, active_style),
    };
    let mut spans = vec![
        Span::raw(" "),
        Span::styled("ᛇ Grein", grein_style),
        Span::styled(" │ ", dim_style),
        Span::styled("⎇ Worktrees", wt_style),
    ];
    if state.worktree_panel.sidebar_view == SidebarView::Worktrees
        && !state.worktree_panel.worktree_filter_query.is_empty()
    {
        spans.push(Span::styled(
            format!(" /{}", state.worktree_panel.worktree_filter_query),
            Style::default().fg(theme.accent_secondary),
        ));
    }
    spans.push(Span::raw(" "));
    Line::from(spans)
}

fn render_worktree_row(
    row: &WorktreeRow,
    is_selected: bool,
    active_worktree_path: Option<&str>,
    theme: &ThemePalette,
) -> Line<'static> {
    match row {
        WorktreeRow::RepoHeader {
            repo_name,
            count,
            collapsed,
            ..
        } => {
            let arrow = if *collapsed { "▸" } else { "▾" };
            let text = format!("{arrow} {repo_name} ({count})");
            if is_selected {
                Line::from(vec![
                    Span::styled(
                        "▌",
                        Style::default()
                            .fg(theme.selection_bar)
                            .bg(theme.selection_bg),
                    ),
                    Span::styled(
                        text,
                        Style::default()
                            .fg(theme.selection_fg)
                            .bg(theme.selection_bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                ])
            } else {
                Line::from(vec![
                    Span::raw(" "),
                    Span::styled(text, theme_text_style(theme).add_modifier(Modifier::BOLD)),
                ])
            }
        }
        WorktreeRow::Entry(entry) => {
            let is_active = active_worktree_path == Some(entry.path.as_str());
            let label = worktree_display_label(entry);
            if is_selected {
                let bg = theme.selection_bg;
                let sel_style = Style::default()
                    .fg(theme.selection_fg)
                    .bg(bg)
                    .add_modifier(Modifier::BOLD);
                let mut spans = vec![
                    Span::styled("▌", Style::default().fg(theme.selection_bar).bg(bg)),
                    Span::styled(" ", Style::default().bg(bg)),
                ];
                if is_active {
                    spans.push(Span::styled(
                        "● ",
                        Style::default()
                            .fg(theme.success)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ));
                } else {
                    spans.push(Span::styled("  ", Style::default().bg(bg)));
                }
                spans.push(Span::styled(label, sel_style));
                if entry.is_primary {
                    spans.push(Span::styled(
                        " (primary)",
                        Style::default().fg(theme.muted).bg(bg),
                    ));
                }
                if entry.dirty_count > 0 {
                    spans.push(Span::styled(
                        format!(" *{}", entry.dirty_count),
                        Style::default().fg(theme.dirty).bg(bg),
                    ));
                }
                super::group_pane::push_diff_stat_spans(
                    &mut spans,
                    " ",
                    entry.added_lines,
                    entry.deleted_lines,
                    Some(bg),
                    false,
                    theme,
                );
                if !entry.attached_thread_ids.is_empty() {
                    spans.push(Span::styled(
                        format!(" [{}]", entry.attached_thread_ids.len()),
                        Style::default().fg(theme.muted).bg(bg),
                    ));
                }
                Line::from(spans)
            } else {
                let label_style = if is_active {
                    Style::default()
                        .fg(theme.user_accent)
                        .add_modifier(Modifier::BOLD)
                } else {
                    theme_text_style(theme)
                };
                let mut spans = vec![Span::raw("  ")];
                if is_active {
                    spans.push(Span::styled(
                        "● ",
                        Style::default()
                            .fg(theme.success)
                            .add_modifier(Modifier::BOLD),
                    ));
                } else {
                    spans.push(Span::raw("  "));
                }
                spans.push(Span::styled(label, label_style));
                if entry.is_primary {
                    spans.push(Span::styled(" (primary)", Style::default().fg(theme.muted)));
                }
                if entry.dirty_count > 0 {
                    spans.push(Span::styled(
                        format!(" *{}", entry.dirty_count),
                        Style::default().fg(theme.dirty),
                    ));
                }
                super::group_pane::push_diff_stat_spans(
                    &mut spans,
                    " ",
                    entry.added_lines,
                    entry.deleted_lines,
                    None,
                    false,
                    theme,
                );
                if !entry.attached_thread_ids.is_empty() {
                    spans.push(Span::styled(
                        format!(" [{}]", entry.attached_thread_ids.len()),
                        Style::default().fg(theme.muted),
                    ));
                }
                Line::from(spans)
            }
        }
    }
}

pub(super) fn render_sidebar_bottom_panel(
    f: &mut Frame,
    inner: Rect,
    state: &AppState,
    tree_focused: bool,
    home_dir: Option<&str>,
    theme: &ThemePalette,
) -> (u16, Option<Position>) {
    if inner.height < 2 || inner.width == 0 {
        return (0, None);
    }

    if let Some(ref rename) = state.interaction.rename_prompt {
        let prompt_rect = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
        let prompt_line = Line::from(vec![
            Span::styled(
                " Rename: ",
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(rename.buffer.clone(), theme_text_style(theme)),
        ]);
        let prompt_bg = if theme.status_bar_bg != Color::Reset {
            theme.status_bar_bg
        } else {
            theme.selection_bg
        };
        f.render_widget(
            Paragraph::new(prompt_line).style(Style::default().bg(prompt_bg)),
            prompt_rect,
        );
        let cursor_pos = if tree_focused && !state.has_active_modal() {
            let prefix = &rename.buffer[..clamp_char_boundary(&rename.buffer, rename.cursor)];
            let cw = Span::raw(prefix).width() as u16;
            Some(Position::new(
                prompt_rect.x + (9 + cw).min(inner.width.saturating_sub(1)),
                prompt_rect.y,
            ))
        } else {
            None
        };
        return (1, cursor_pos);
    }

    let inner_w = inner.width as usize;
    let footer_text = if inner_w <= 1 {
        String::new()
    } else {
        let avail = inner_w - 1;
        let body = match state.worktree_panel.sidebar_view {
            SidebarView::Grein => truncate_single_line(
                &super::group_pane::format_grein_sidebar_footer(state),
                avail,
            ),
            SidebarView::Worktrees => {
                let repos: BTreeSet<&str> = state
                    .worktree_panel
                    .worktrees
                    .iter()
                    .map(|w| w.repo_root.as_str())
                    .collect();
                let target_id = state.active_thread_id();
                let raw_title = state
                    .thread_store
                    .threads
                    .iter()
                    .find(|t| t.id == target_id)
                    .map(|t| t.title.as_str())
                    .unwrap_or(target_id);
                let target_title =
                    state.display_title_for_with_home(target_id, raw_title, home_dir);
                let counts = format!(
                    " · {} repos · {} wt",
                    repos.len(),
                    state.worktree_panel.worktrees.len()
                );
                let counts_w = display_width(&counts);
                let prefix = "Target: ";
                let prefix_w = display_width(prefix);
                if avail >= prefix_w + counts_w + 2 {
                    let max_title = avail - prefix_w - counts_w;
                    let short_title = truncate_single_line(&target_title, max_title);
                    format!("{prefix}{short_title}{counts}")
                } else if avail >= counts_w + 2 {
                    let max_title = avail - counts_w;
                    let short_title = truncate_single_line(&target_title, max_title);
                    format!("{short_title}{counts}")
                } else {
                    truncate_single_line(&format!("{prefix}{target_title}{counts}"), avail)
                }
            }
        };
        format!(" {body}")
    };
    let footer_rect = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            footer_text,
            Style::default().fg(theme.muted),
        ))),
        footer_rect,
    );
    (1, None)
}

pub(super) fn render_worktrees_view(
    f: &mut Frame,
    area: Rect,
    state: &AppState,
    tree_focused: bool,
    home_dir: Option<&str>,
    theme: &ThemePalette,
) -> TreeRenderResult {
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

    let show_filter_bar = state.worktree_panel.worktree_filter_active
        || !state.worktree_panel.worktree_filter_query.is_empty();
    let filter_h = u16::from(show_filter_bar && inner.height >= 2);
    let mut cursor_pos = None;

    if filter_h == 1 {
        let hint = if state.worktree_panel.worktree_filter_active {
            " (Enter/Esc)"
        } else {
            " (Esc clear)"
        };
        let filter_line = Line::from(vec![
            Span::styled(
                "/",
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                state.worktree_panel.worktree_filter_query.clone(),
                theme_text_style(theme),
            ),
            Span::styled(hint, Style::default().fg(theme.muted)),
        ]);
        f.render_widget(
            Paragraph::new(filter_line),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );
        if state.worktree_panel.worktree_filter_active
            && tree_focused
            && !state.has_active_modal()
            && !state.interaction.transcript_search.editing
        {
            let q = &state.worktree_panel.worktree_filter_query;
            let cursor_idx =
                crate::search::clamp_char_boundary(q, state.worktree_panel.worktree_filter_cursor);
            let q_w = Span::raw(&q[..cursor_idx]).width() as u16;
            let cursor_x = inner.x + (1 + q_w).min(inner.width.saturating_sub(1));
            cursor_pos = Some(Position::new(cursor_x, inner.y));
        }
    }

    let avail_for_bottom = inner.height.saturating_sub(filter_h);
    let bottom_area = Rect::new(inner.x, inner.y + filter_h, inner.width, avail_for_bottom);
    let (bottom_h, prompt_cursor) =
        render_sidebar_bottom_panel(f, bottom_area, state, tree_focused, home_dir, theme);
    if let Some(pc) = prompt_cursor {
        cursor_pos = Some(pc);
    }

    let list_area = Rect::new(
        inner.x,
        inner.y + filter_h,
        inner.width,
        avail_for_bottom.saturating_sub(bottom_h),
    );
    if list_area.height == 0 {
        return TreeRenderResult {
            tree_scroll: state.thread_store.tree.scroll_offset,
            worktree_scroll: state.worktree_panel.worktree_scroll_offset,
            cursor_pos,
            overflow_line: None,
            tree_inner: None,
        };
    }

    let rows = state.visible_worktree_rows();
    let active_path = state.active_worktree_path();
    let (lines, selected_line_idx) = if rows.is_empty() {
        let msg = if state.worktree_panel.worktree_list_in_flight {
            "  Loading worktrees..."
        } else if !state.worktree_panel.worktree_filter_query.is_empty() {
            "  No matching worktrees"
        } else {
            "  No git worktrees found"
        };
        (
            vec![Line::from(Span::styled(
                msg,
                Style::default().fg(theme.muted),
            ))],
            None,
        )
    } else {
        let sel = state
            .worktree_panel
            .worktree_selected_idx
            .min(rows.len() - 1);
        let built: Vec<Line<'static>> = rows
            .iter()
            .enumerate()
            .map(|(idx, row)| render_worktree_row(row, idx == sel, active_path.as_deref(), theme))
            .collect();
        (built, Some(sel))
    };

    let scroll_offset = compute_tree_scroll_offset(
        state
            .worktree_panel
            .worktree_scroll_offset
            .min(u16::MAX as usize) as u16,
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
            let line = lines.get(sel_idx)?;
            (line.width() > list_area.width as usize)
                .then(|| (list_area.x, list_area.y + rel_y, line.clone()))
        })
    } else {
        None
    };

    let display_lines: Vec<Line<'static>> = lines
        .into_iter()
        .map(|l| truncate_line_spans_to_width(l, list_area.width as usize))
        .collect();
    f.render_widget(
        Paragraph::new(display_lines).scroll((scroll_offset, 0)),
        list_area,
    );
    TreeRenderResult {
        tree_scroll: state.thread_store.tree.scroll_offset,
        worktree_scroll: scroll_offset as usize,
        cursor_pos,
        overflow_line,
        tree_inner: (list_area.width > 0 && list_area.height > 0).then_some(list_area),
    }
}
