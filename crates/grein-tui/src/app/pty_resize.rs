use ratatui::layout::Rect;

use super::types::{App, AppAction};

pub(crate) fn visible_split_terminal_sizes(app: &App, area: Rect) -> Vec<(String, u16, u16)> {
    if !app.split.is_split() || area.width == 0 || area.height == 0 {
        return Vec::new();
    }
    let layout = crate::render::compute_app_layout(app, area, 0, true);
    let stage_preview_active = app.is_stage_preview_active();
    let slots = app
        .split
        .compute_split_rects_with_preview(layout.transcript_area, stage_preview_active);
    let showing_worktrees_diff = app.is_worktree_diff_preview();
    let has_stage_preview = app.stage_override_preview_id().is_some();
    let showing_inspector = app.is_subagent_inspector_visible()
        || app
            .active_visible_stage_feature()
            .is_some_and(|f| f != crate::features::FeatureId::ControlTower);

    let mut out = Vec::new();
    for slot in slots {
        if !slot.is_pinned && (showing_worktrees_diff || has_stage_preview || showing_inspector) {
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
        if let Some(area) = app.interaction.last_frame_area {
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
    if app.thread_store.last_pty_sizes.get(thread_id).copied() == Some((rows, cols)) {
        return;
    }
    app.thread_store
        .last_pty_sizes
        .insert(thread_id.to_string(), (rows, cols));
    app.pending_actions.retain(
        |action| !matches!(action, AppAction::PtyResize { thread_id: tid, .. } if tid == thread_id),
    );
    app.pending_actions.push_back(AppAction::PtyResize {
        thread_id: thread_id.to_string(),
        rows,
        cols,
    });
}

pub(crate) fn sync_rendered_split_pty_sizes(app: &mut App, sizes: &[(String, u16, u16)]) {
    if app.split.active_divider_drag.is_some() {
        return;
    }
    for (tid, rows, cols) in sizes {
        queue_pty_resize_if_changed(app, tid, *rows, *cols);
        if !app.thread_store.pty_screens.contains_key(tid) {
            let already_queued = app
                .pending_actions
                .iter()
                .any(|a| matches!(a, AppAction::PtySnapshot { thread_id, .. } if thread_id == tid));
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
    let Some(area) = app.interaction.last_frame_area else {
        return;
    };
    let sizes = visible_split_terminal_sizes(app, area);
    if let Some((_, rows, cols)) = sizes
        .iter()
        .find(|(tid, _, _)| tid == &app.thread_store.active_thread_id)
        .or_else(|| sizes.first())
    {
        app.interaction.terminal_pane_size = (*rows, *cols);
    }
    sync_rendered_split_pty_sizes(app, &sizes);
}

impl App {
    pub(crate) fn apply_frame_layout(&mut self, output: crate::render::FrameLayoutOutput) {
        self.transcript_viewport_mut(&output.thread_id)
            .set_max_scroll(output.max_scroll);
        self.thread_store.tree.scroll_offset = output.tree_scroll;
        self.worktree_panel.worktree_scroll_offset = output.worktree_scroll;
        self.worktree_panel.worktree_diff_scroll = output.worktree_diff_scroll;
        self.worktree_panel.worktree_diff_max_scroll = output.worktree_diff_max_scroll;
        if let Some(sub_max) = output.subagent_max_scroll {
            self.interaction
                .subagent_inspector_scroll
                .apply_max_scroll(sub_max);
        }
        self.apply_trace_inspector_max_scroll(output.trace_max_scroll, output.trace_scroll_y);
        self.apply_control_tower_layout(
            output.tower_max_scroll,
            output.tower_scroll_y,
            output.tower_hit_map,
        );
        self.apply_race_scorecard_layout(
            output.race_max_scroll,
            output.race_scroll_y,
            output.race_hit_map,
        );
        self.apply_snapshots_layout(
            output.snapshots_max_scroll,
            output.snapshots_scroll_y,
            output.snapshots_hit_map,
            output.snapshots_diff_max_scroll,
            output.snapshots_diff_scroll_y,
            output.snapshots_diff_viewport_height,
        );
        self.interaction.transcript_viewport_height = output.transcript_inner_height;
        self.composer.composer_scroll_y = output.composer_scroll_y;
        self.composer.last_composer_inner_width = output.composer_inner_width;
        self.interaction.last_frame_area = Some(output.frame_area);
        self.interaction.pane_rects = output.pane_rects;
        self.interaction.last_transcript_scroll_y = output.transcript_scroll_y;
        self.interaction.last_rendered_lines = output.rendered_lines;
        self.interaction.last_rendered_meta = output.rendered_meta;
        self.interaction.settings_modal_hit_map = output.settings_modal_hit_map;
        self.interaction.side_question_modal_hit_map = output.side_question_modal_hit_map;
        self.interaction.queued_strip_hit_map = output.queued_strip_hit_map;
        if let Some(split_panes) = output.split_rendered_panes {
            self.split.rendered_panes = split_panes;
            self.split.dividers = output.split_dividers.unwrap_or_default();
            self.split.split_main_area = output.split_main_area;
            for (tid, max_s) in output.split_agent_max_scrolls {
                self.transcript_viewport_mut(&tid).set_max_scroll(max_s);
            }
            if self.split.active_divider_drag.is_none() {
                sync_rendered_split_pty_sizes(self, &output.split_terminal_sizes);
            }
            if let Some((rows, cols)) = output.terminal_inner_size {
                if rows >= 1 && cols >= 1 {
                    self.interaction.terminal_pane_size = (rows, cols);
                }
            }
        } else {
            self.split.clear_transient_hit_state();
            self.split.split_main_area = None;
            if let Some((rows, cols)) = output.terminal_inner_size {
                if rows >= 1 && cols >= 1 {
                    self.interaction.terminal_pane_size = (rows, cols);
                    if !output.display_is_preview && self.active_is_terminal() {
                        let active_id = self.thread_store.active_thread_id.clone();
                        queue_pty_resize_if_changed(self, &active_id, rows, cols);
                    }
                }
            }
        }
        if let Some(updated_search) = output.updated_search {
            self.interaction.transcript_search = updated_search;
        }
        if let Some(help) = self.modals.help_mut() {
            help.scroll_offset = output.help_scroll_offset;
            help.max_scroll = output.help_max_scroll;
        }
        if self.modals.active_permission().is_some() {
            self.modals.permission_scroll_offset = output.permission_scroll_offset;
            self.modals.permission_max_scroll = output.permission_max_scroll;
        } else {
            self.modals.permission_scroll_offset = 0;
            self.modals.permission_max_scroll = 0;
        }
    }

    pub(crate) fn apply_trace_inspector_max_scroll(
        &mut self,
        trace_max_scroll: Option<usize>,
        trace_scroll_y: usize,
    ) {
        if let Some(max_scroll) = trace_max_scroll {
            if let Some(ref mut trace) = self.interaction.trace_inspector {
                trace.apply_layout(max_scroll, trace_scroll_y);
            }
        }
    }
}
