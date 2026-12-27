use std::collections::{HashSet, VecDeque};

use crate::app::{
    worktree_display_label, AppState, ConfigPickerModal, PendingActionConfirm, PendingQuitConfirm,
    PendingThreadDelete, PendingWorktreeDelete, WorktreeAutocompleteItem,
};
use crate::theme::{ThemePalette, ThemePickerModal};
use crate::ui::tree::compute_tree_scroll_offset;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
use ratatui::Frame;

use super::layout::{centered_popup_rect, rounded_block, rounded_popup_block, theme_text_style};
use super::settings_modal::{render_settings_modal_with_color_support, SettingsModalHitMap};

pub(super) fn render_config_picker_modal(
    f: &mut Frame,
    area: Rect,
    picker: &ConfigPickerModal,
    theme: &ThemePalette,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let popup_width = area.width.saturating_sub(6).clamp(32, 74).min(area.width);
    let content_rows = picker.options.len() + 3;
    let popup_height = (content_rows as u16 + 2)
        .min(area.height.saturating_sub(2).max(7))
        .min(area.height.max(1));
    let popup_x = area.x + area.width.saturating_sub(popup_width) / 2;
    let popup_y = area.y + area.height.saturating_sub(popup_height) / 2;
    let popup_area = Rect::new(popup_x, popup_y, popup_width, popup_height);

    f.render_widget(Clear, popup_area);
    let block = rounded_block(theme, true).title(format!(" Select {} ", picker.title));
    let inner = block.inner(popup_area);
    f.render_widget(block, popup_area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let scope_style = if picker.set_default {
        Style::default()
            .fg(theme.warning)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    };
    let scope_label = if picker.set_default {
        "Default for new branches"
    } else {
        "This branch only"
    };
    let scope_alt = if picker.set_default {
        "This branch only"
    } else {
        "Default for new branches"
    };
    let scope_line = Line::from(vec![
        Span::styled(" Scope: ", Style::default().fg(theme.muted)),
        Span::styled(format!("[{scope_label}]"), scope_style),
        Span::styled(
            format!("  (Tab/d: {scope_alt})"),
            Style::default().fg(theme.muted),
        ),
    ]);

    let footer_line = Line::from(Span::styled(
        " ↑/↓/j/k Move · Enter Apply · Tab/d Scope · Esc/q Close",
        Style::default().fg(theme.muted),
    ));

    let opt_height = inner.height.saturating_sub(2) as usize;
    let mut opt_lines = Vec::with_capacity(picker.options.len());
    for (idx, choice) in picker.options.iter().enumerate() {
        let is_selected = idx == picker.selected_index;
        let is_active = choice.value == picker.current_value;
        let marker = if is_selected { "▌ " } else { "  " };
        let label = if !choice.name.is_empty() && choice.name != choice.value {
            format!("{} ({})", choice.name, choice.value)
        } else {
            choice.value.clone()
        };
        let desc = choice
            .description
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty());

        if is_selected {
            let bg = theme.selection_bg;
            let sel_style = Style::default()
                .fg(theme.selection_fg)
                .bg(bg)
                .add_modifier(Modifier::BOLD);
            let mut spans = vec![Span::styled(
                marker,
                Style::default().fg(theme.selection_bar).bg(bg),
            )];
            if is_active {
                spans.push(Span::styled(
                    "✓ ",
                    Style::default()
                        .fg(theme.success)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                spans.push(Span::styled("  ", Style::default().bg(bg)));
            }
            spans.push(Span::styled(label, sel_style));
            if let Some(d) = desc {
                spans.push(Span::styled(
                    format!(" — {d}"),
                    Style::default().fg(theme.muted).bg(bg),
                ));
            }
            opt_lines.push(Line::from(spans));
        } else if is_active {
            let active_style = Style::default()
                .fg(theme.success)
                .add_modifier(Modifier::BOLD);
            let mut spans = vec![
                Span::raw(marker),
                Span::styled("✓ ", active_style),
                Span::styled(label, active_style),
            ];
            if let Some(d) = desc {
                spans.push(Span::styled(
                    format!(" — {d}"),
                    Style::default().fg(theme.muted),
                ));
            }
            opt_lines.push(Line::from(spans));
        } else {
            let mut spans = vec![
                Span::raw(marker),
                Span::raw("  "),
                Span::styled(label, theme_text_style(theme)),
            ];
            if let Some(d) = desc {
                spans.push(Span::styled(
                    format!(" — {d}"),
                    Style::default().fg(theme.muted),
                ));
            }
            opt_lines.push(Line::from(spans));
        }
    }

    let scroll_y = if opt_height == 0 || opt_lines.len() <= opt_height {
        0
    } else {
        let max_s = opt_lines.len() - opt_height;
        if picker.selected_index >= opt_height {
            (picker.selected_index + 1 - opt_height).min(max_s) as u16
        } else {
            0
        }
    };

    f.render_widget(
        Paragraph::new(scope_line),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    if opt_height > 0 {
        f.render_widget(
            Paragraph::new(opt_lines).scroll((scroll_y, 0)),
            Rect::new(inner.x, inner.y + 1, inner.width, opt_height as u16),
        );
    }
    if inner.height >= 2 {
        f.render_widget(
            Paragraph::new(footer_line),
            Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
        );
    }
}

pub(super) fn render_theme_picker_modal(
    f: &mut Frame,
    area: Rect,
    picker: &ThemePickerModal,
    state: &AppState,
    theme: &ThemePalette,
    truecolor: bool,
) -> Option<SettingsModalHitMap> {
    render_settings_modal_with_color_support(f, area, picker, state, theme, truecolor)
}

pub(super) fn render_worktree_delete_modal(
    f: &mut Frame,
    area: Rect,
    pending: &PendingWorktreeDelete,
    theme: &ThemePalette,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let popup_width = area.width.saturating_sub(8).clamp(28, 72).min(area.width);
    let mut lines = Vec::new();
    lines.push(Line::raw(""));
    if pending.dirty_count > 0 {
        lines.push(Line::from(Span::styled(
            format!(
                "Dirty ({} files)! Force delete {}? [y/N]",
                pending.dirty_count, pending.label
            ),
            Style::default()
                .fg(theme.error)
                .add_modifier(Modifier::BOLD),
        )));
    } else {
        lines.push(Line::from(Span::styled(
            format!("Delete worktree {}? [y/N]", pending.label),
            theme_text_style(theme).add_modifier(Modifier::BOLD),
        )));
    }
    lines.push(Line::from(Span::styled(
        format!("Path: {}", pending.path),
        Style::default().fg(theme.muted),
    )));
    if pending.attached_count > 0 {
        lines.push(Line::from(Span::styled(
            format!(
                "{} attached thread(s) will reset to repo root",
                pending.attached_count
            ),
            Style::default().fg(theme.warning),
        )));
    } else if pending.dirty_count == 0 {
        lines.push(Line::from(Span::styled(
            "Clean working tree · 0 attached thread(s)",
            Style::default().fg(theme.muted),
        )));
    } else {
        lines.push(Line::from(Span::styled(
            "0 attached thread(s)",
            Style::default().fg(theme.muted),
        )));
    }
    lines.push(Line::raw(""));
    lines.push(Line::from(Span::styled(
        "[y] Delete  [n/Esc] Cancel",
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    )));

    let popup_height = (lines.len() as u16 + 3).max(8).min(area.height.max(1));
    let popup_area = centered_popup_rect(area, popup_width, popup_height);

    f.render_widget(Clear, popup_area);
    let border_color = if pending.dirty_count > 0 {
        theme.error
    } else {
        theme.warning
    };
    let block = rounded_popup_block(theme, " Delete Worktree ", border_color);
    let widget = Paragraph::new(lines)
        .block(block)
        .wrap(Wrap { trim: false });
    f.render_widget(widget, popup_area);
}

fn collect_thread_subtree<'a>(state: &'a AppState, root_id: &'a str) -> HashSet<&'a str> {
    let mut visited: HashSet<&'a str> = HashSet::new();
    let mut queue: VecDeque<&'a str> = VecDeque::new();
    visited.insert(root_id);
    queue.push_back(root_id);
    while let Some(curr) = queue.pop_front() {
        for (tid, meta) in &state.thread_store.thread_meta {
            if meta.parent_thread_id.as_deref() == Some(curr)
                && state.thread_store.contains_thread(tid.as_str())
                && visited.insert(tid.as_str())
            {
                queue.push_back(tid.as_str());
            }
        }
    }
    visited
}

pub(super) fn render_thread_delete_modal(
    f: &mut Frame,
    area: Rect,
    pending: &PendingThreadDelete,
    state: &AppState,
    theme: &ThemePalette,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let popup_width = area.width.saturating_sub(8).clamp(28, 64).min(area.width);
    let display = if pending.title.trim().is_empty() {
        pending.thread_id.clone()
    } else {
        pending.title.clone()
    };
    let subtree = collect_thread_subtree(state, &pending.thread_id);
    let descendant_count = subtree.len().saturating_sub(1);
    let is_group = state
        .thread_store
        .thread_meta
        .get(&pending.thread_id)
        .is_some_and(|m| m.kind == grein_core::ThreadKind::Group);
    let direct_child_count = state
        .thread_store
        .thread_meta
        .values()
        .filter(|m| {
            m.parent_thread_id.as_deref() == Some(pending.thread_id.as_str())
                && state.thread_store.contains_thread(&m.thread_id)
        })
        .count();
    let will_reseed_default = is_group
        && !state
            .thread_store
            .threads
            .iter()
            .any(|t| !subtree.contains(t.id.as_str()) && !state.is_group_thread(&t.id));
    let impact_msg = if descendant_count == 0 {
        "No child contexts under this thread.".to_string()
    } else if is_group {
        format!("{descendant_count} descendant context(s) under this group will also be deleted.")
    } else {
        format!("{direct_child_count} child context(s) under it will be reparented.")
    };
    let mut lines = vec![
        Line::raw(""),
        Line::from(Span::styled(
            format!("Delete context \"{display}\"?"),
            theme_text_style(theme).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            impact_msg,
            Style::default().fg(if descendant_count > 0 && is_group {
                theme.warning
            } else {
                theme.muted
            }),
        )),
    ];
    if will_reseed_default {
        lines.push(Line::from(Span::styled(
            "A fresh default workspace thread will be created.",
            Style::default().fg(theme.accent),
        )));
    }
    lines.extend([
        Line::raw(""),
        Line::from(Span::styled(
            "[y] Delete  [n/Esc] Cancel",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )),
    ]);
    let popup_height = (lines.len() as u16 + 3).max(8).min(area.height.max(1));
    let popup_area = centered_popup_rect(area, popup_width, popup_height);

    f.render_widget(Clear, popup_area);
    let block = rounded_popup_block(theme, " Delete Context ", theme.warning);
    f.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        popup_area,
    );
}

pub(super) fn render_action_confirm_modal(
    f: &mut Frame,
    area: Rect,
    pending: &PendingActionConfirm,
    theme: &ThemePalette,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let popup_width = area.width.saturating_sub(8).clamp(30, 68).min(area.width);
    let lines = vec![
        Line::raw(""),
        Line::from(Span::styled(
            pending.summary.clone(),
            theme_text_style(theme).add_modifier(Modifier::BOLD),
        )),
        Line::raw(""),
        Line::from(Span::styled(
            format!("[y] {}  [n/Esc] Cancel", pending.confirm_label),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )),
    ];
    let popup_height = (lines.len() as u16 + 3).max(7).min(area.height.max(1));
    let popup_area = centered_popup_rect(area, popup_width, popup_height);

    f.render_widget(Clear, popup_area);
    let block = rounded_popup_block(theme, pending.title.clone(), theme.warning);
    f.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        popup_area,
    );
}

pub(super) fn render_quit_confirm_modal(
    f: &mut Frame,
    area: Rect,
    pending: &PendingQuitConfirm,
    theme: &ThemePalette,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let popup_width = area.width.saturating_sub(8).clamp(28, 60).min(area.width);
    let mut details = Vec::new();
    if pending.active_terminals > 0 {
        details.push(format!("{} live shell(s)", pending.active_terminals));
    }
    if pending.busy_agents > 0 {
        details.push(format!("{} running agent turn(s)", pending.busy_agents));
    }
    let summary = details.join(" and ");
    let lines = vec![
        Line::raw(""),
        Line::from(Span::styled(
            format!("Quit Grein while {summary} active?"),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        )),
        Line::raw(""),
        Line::from(Span::styled(
            "[y] Quit  [n/Esc] Cancel",
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        )),
    ];
    let popup_height = (lines.len() as u16 + 3).max(7).min(area.height.max(1));
    let popup_area = centered_popup_rect(area, popup_width, popup_height);

    f.render_widget(Clear, popup_area);
    let block = rounded_popup_block(theme, " Confirm Quit ", theme.warning);
    f.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        popup_area,
    );
}

pub(super) fn render_worktree_autocomplete_popup(
    f: &mut Frame,
    composer_area: Rect,
    state: &AppState,
    theme: &ThemePalette,
) -> Option<Rect> {
    if composer_area.y < 3 || composer_area.width < 20 {
        return None;
    }
    let candidates = state.worktree_autocomplete_candidates();
    if candidates.is_empty() {
        return None;
    }
    let max_visible = candidates.len().min(8);
    let popup_height = (max_visible as u16 + 2).min(composer_area.y);
    if popup_height < 3 {
        return None;
    }
    let popup_y = composer_area.y.saturating_sub(popup_height);
    let popup_area = Rect::new(composer_area.x, popup_y, composer_area.width, popup_height);

    f.render_widget(Clear, popup_area);
    let block = rounded_block(theme, true).title(" Worktrees (Tab complete · Enter attach) ");
    let inner = block.inner(popup_area);
    f.render_widget(block, popup_area);

    if inner.width == 0 || inner.height == 0 {
        return Some(popup_area);
    }

    let selected = state
        .worktree_panel
        .worktree_autocomplete_idx
        .min(candidates.len() - 1);
    let scroll = compute_tree_scroll_offset(0, Some(selected), candidates.len(), inner.height);
    let lines: Vec<Line<'static>> = candidates
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            let is_selected = idx == selected;
            let bg = theme.selection_bg;
            let sel_style = Style::default()
                .fg(theme.selection_fg)
                .bg(bg)
                .add_modifier(Modifier::BOLD);
            match item {
                WorktreeAutocompleteItem::CreateNew => {
                    if is_selected {
                        Line::from(vec![
                            Span::styled("▌ ", Style::default().fg(theme.selection_bar).bg(bg)),
                            Span::styled("+ New isolated worktree", sel_style),
                            Span::styled(
                                " — create branch worktree",
                                Style::default().fg(theme.muted).bg(bg),
                            ),
                        ])
                    } else {
                        Line::from(vec![
                            Span::styled(
                                "  + New isolated worktree",
                                Style::default()
                                    .fg(theme.success)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                " — create branch worktree",
                                Style::default().fg(theme.muted),
                            ),
                        ])
                    }
                }
                WorktreeAutocompleteItem::Existing(entry) => {
                    let branch = worktree_display_label(entry);
                    let primary_tag = if entry.is_primary { " (primary)" } else { "" };
                    if is_selected {
                        let mut spans = vec![
                            Span::styled("▌ ", Style::default().fg(theme.selection_bar).bg(bg)),
                            Span::styled(
                                format!("{} │ {branch}{primary_tag}", entry.repo_name),
                                sel_style,
                            ),
                        ];
                        if entry.dirty_count > 0 {
                            spans.push(Span::styled(" │ ", sel_style));
                            spans.push(Span::styled(
                                format!("*{}", entry.dirty_count),
                                Style::default()
                                    .fg(theme.dirty)
                                    .bg(bg)
                                    .add_modifier(Modifier::BOLD),
                            ));
                        }
                        if !entry.attached_thread_ids.is_empty() {
                            spans.push(Span::styled(
                                format!(" [{}]", entry.attached_thread_ids.len()),
                                Style::default().fg(theme.muted).bg(bg),
                            ));
                        }
                        Line::from(spans)
                    } else {
                        let mut spans = vec![
                            Span::raw("  "),
                            Span::styled(
                                entry.repo_name.clone(),
                                Style::default().fg(theme.accent),
                            ),
                            Span::styled(" │ ", Style::default().fg(theme.muted)),
                            Span::styled(format!("{branch}{primary_tag}"), theme_text_style(theme)),
                        ];
                        if entry.dirty_count > 0 {
                            spans.push(Span::styled(" │ ", Style::default().fg(theme.muted)));
                            spans.push(Span::styled(
                                format!("*{}", entry.dirty_count),
                                Style::default().fg(theme.dirty),
                            ));
                        }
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
        })
        .collect();

    f.render_widget(Paragraph::new(lines).scroll((scroll, 0)), inner);
    Some(popup_area)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, ThreadItem};
    use crate::engine_port::ThreadMeta;
    use grein_core::ThreadKind;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn item(id: &str) -> ThreadItem {
        ThreadItem {
            id: id.to_string(),
            title: id.to_string(),
            custom_name: None,
            anchors: Vec::new(),
        }
    }

    fn render_delete_text(app: &App, pending: &PendingThreadDelete) -> String {
        let theme = ThemePalette::default();
        let mut term = Terminal::new(TestBackend::new(80, 14)).unwrap();
        term.draw(|f| render_thread_delete_modal(f, f.area(), pending, app, &theme))
            .unwrap();
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn thread_delete_modal_ignores_stale_meta_and_counts_direct_children_for_non_group() {
        let mut app = App::default();
        app.thread_store
            .replace_threads(vec![item("g1"), item("c1"), item("gc1")]);
        app.thread_store.thread_meta.insert(
            "g1".to_string(),
            ThreadMeta {
                thread_id: "g1".to_string(),
                kind: ThreadKind::Group,
                ..ThreadMeta::default()
            },
        );
        app.thread_store.thread_meta.insert(
            "c1".to_string(),
            ThreadMeta {
                thread_id: "c1".to_string(),
                parent_thread_id: Some("g1".to_string()),
                kind: ThreadKind::Agent,
                ..ThreadMeta::default()
            },
        );
        app.thread_store.thread_meta.insert(
            "gc1".to_string(),
            ThreadMeta {
                thread_id: "gc1".to_string(),
                parent_thread_id: Some("c1".to_string()),
                kind: ThreadKind::Agent,
                ..ThreadMeta::default()
            },
        );
        app.thread_store.thread_meta.insert(
            "stale-1".to_string(),
            ThreadMeta {
                thread_id: "stale-1".to_string(),
                parent_thread_id: Some("g1".to_string()),
                kind: ThreadKind::Agent,
                ..ThreadMeta::default()
            },
        );
        app.thread_store.thread_meta.insert(
            "stale-2".to_string(),
            ThreadMeta {
                thread_id: "stale-2".to_string(),
                parent_thread_id: Some("c1".to_string()),
                kind: ThreadKind::Agent,
                ..ThreadMeta::default()
            },
        );

        assert_eq!(collect_thread_subtree(&app, "g1").len(), 3);
        let group_text = render_delete_text(
            &app,
            &PendingThreadDelete {
                thread_id: "g1".to_string(),
                title: "G1".to_string(),
            },
        );
        assert!(
            group_text.contains("2 descendant context(s) under this group will also be deleted."),
            "{group_text}"
        );

        app.thread_store.thread_meta.insert(
            "ggc1".to_string(),
            ThreadMeta {
                thread_id: "ggc1".to_string(),
                parent_thread_id: Some("gc1".to_string()),
                kind: ThreadKind::Agent,
                ..ThreadMeta::default()
            },
        );
        app.thread_store.push_thread(item("ggc1"));
        let agent_text = render_delete_text(
            &app,
            &PendingThreadDelete {
                thread_id: "c1".to_string(),
                title: "C1".to_string(),
            },
        );
        assert!(
            agent_text.contains("1 child context(s) under it will be reparented."),
            "{agent_text}"
        );
    }
}
