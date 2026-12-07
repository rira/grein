use ratatui::layout::Rect;

use crate::app::{App, AppAction, FocusedPane, SidebarView};

pub(crate) fn visible_split_terminal_sizes(app: &App, area: Rect) -> Vec<(String, u16, u16)> {
    if !app.split.is_split() || area.width == 0 || area.height == 0 {
        return Vec::new();
    }
    let layout = crate::render::compute_app_layout(app, area, 0, true);
    let slots = app.split.compute_split_rects(layout.transcript_area);
    let tree_focused = app.focused_pane == FocusedPane::Tree;
    let showing_worktrees_diff =
        tree_focused && !app.sidebar_hidden && app.sidebar_view == SidebarView::Worktrees;
    let has_stage_preview = tree_focused
        && !app.sidebar_hidden
        && app.sidebar_view == SidebarView::Grein
        && app
            .tree
            .selected_index()
            .and_then(|idx| app.tree.nodes.get(idx))
            .is_some_and(|node| {
                let sel_id = match node {
                    crate::ui::tree::TreeNode::Thread(t) => t.id.as_str(),
                    crate::ui::tree::TreeNode::Anchor(a) => a.thread_id.as_str(),
                };
                !app.split.is_pinned(sel_id)
                    && app.split.active_stage.as_deref() != Some(sel_id)
                    && !(app.split.active_stage.is_none() && app.is_group_thread(sel_id))
            });

    let mut out = Vec::new();
    for slot in slots {
        if !slot.is_pinned && (showing_worktrees_diff || has_stage_preview) {
            continue;
        }
        let Some(ref tid) = slot.thread_id else {
            continue;
        };
        if !app.is_terminal_thread(tid) {
            continue;
        }
        let cols = slot.rect.width.saturating_sub(2);
        let rows = slot.rect.height.saturating_sub(2);
        if rows >= 1 && cols >= 1 {
            out.push((tid.clone(), rows, cols));
        }
    }
    out
}

pub(crate) fn pty_dims_for_thread(app: &App, thread_id: &str) -> (u16, u16) {
    if app.split.is_split() {
        if let Some(area) = app.last_frame_area {
            if let Some((_, rows, cols)) = visible_split_terminal_sizes(app, area)
                .into_iter()
                .find(|(tid, _, _)| tid == thread_id)
            {
                return (rows, cols);
            }
        }
    }
    app.current_terminal_dims_or_default()
}

pub(crate) fn queue_pty_resize_if_changed(app: &mut App, thread_id: &str, rows: u16, cols: u16) {
    if rows == 0 || cols == 0 {
        return;
    }
    if app.last_pty_sizes.get(thread_id).copied() == Some((rows, cols)) {
        return;
    }
    app.last_pty_sizes
        .insert(thread_id.to_string(), (rows, cols));
    app.pending_actions.retain(|action| {
        !matches!(action, AppAction::PtyResize { thread_id: tid, .. } if tid == thread_id)
    });
    app.pending_actions.push_back(AppAction::PtyResize {
        thread_id: thread_id.to_string(),
        rows,
        cols,
    });
}

pub(crate) fn sync_rendered_split_pty_sizes(app: &mut App, sizes: &[(String, u16, u16)]) {
    for (tid, rows, cols) in sizes {
        queue_pty_resize_if_changed(app, tid, *rows, *cols);
        if !app.pty_screens.contains_key(tid) {
            let already_queued = app.pending_actions.iter().any(|a| {
                matches!(a, AppAction::PtySnapshot { thread_id, .. } if thread_id == tid)
            });
            if !already_queued && *rows >= 1 && *cols >= 1 {
                app.pending_actions.push_back(AppAction::PtySnapshot {
                    thread_id: tid.clone(),
                    rows: *rows,
                    cols: *cols,
                });
            }
        }
    }
}

pub(crate) fn queue_split_terminal_resizes(app: &mut App) {
    let Some(area) = app.last_frame_area else {
        return;
    };
    let sizes = visible_split_terminal_sizes(app, area);
    if let Some((_, rows, cols)) = sizes
        .iter()
        .find(|(tid, _, _)| tid == &app.active_thread_id)
        .or_else(|| sizes.first())
    {
        app.terminal_pane_size = (*rows, *cols);
    }
    sync_rendered_split_pty_sizes(app, &sizes);
}
