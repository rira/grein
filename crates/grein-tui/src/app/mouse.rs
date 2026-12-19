use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};

use crate::engine_port::PtyCell;
use crate::markdown::LineMeta;
use crate::search::line_plain_text;
use crate::theme::SettingsModalTab;
use crate::selection::{
    extract_lines_selection, extract_pty_selection, PaneRects, PaneSelection, SelectionPane,
};
use crate::ui::tree::TreeNode;

use super::mouse_selection::{clamp_pos_to_content, resolve_table_cell_cols_for_pane};
use super::transcript_ops::TranscriptScroll;
use super::types::{App, AppAction, FocusedPane, SidebarView};

impl App {
    pub fn clear_pane_selection(&mut self) {
        self.interaction.pane_selection = None;
        self.interaction.frozen_pty_snapshot = None;
        self.interaction.last_click_info = None;
        self.split.selection_slot = None;
        self.clear_copy_flash();
    }

    pub fn read_primary_or_clipboard(&self) -> Result<String, String> {
        match self.services.clipboard.read_primary() {
            Ok(s) if !s.is_empty() => Ok(s),
            Ok(_) => self.services.clipboard.read_clipboard().or(Ok(String::new())),
            Err(_) => self.services.clipboard.read_clipboard(),
        }
    }

    pub(super) fn visible_right_pane_target(&self) -> (SelectionPane, String) {
        let tree_focused = self.interaction.focused_pane == FocusedPane::Tree;
        if tree_focused && !self.ui_prefs.sidebar_hidden && self.worktree_panel.sidebar_view == SidebarView::Worktrees {
            return (SelectionPane::WorktreeDiff, self.thread_store.active_thread_id.clone());
        }
        if let Some((ref parent_id, _)) = self.interaction.inspected_subagent {
            return (SelectionPane::SubagentInspector, parent_id.clone());
        }
        if let Some(ref trace) = self.interaction.trace_inspector {
            return (SelectionPane::TraceInspector, trace.thread_id.clone());
        }
        let display_thread_id =
            if tree_focused && !self.ui_prefs.sidebar_hidden && self.worktree_panel.sidebar_view == SidebarView::Grein {
                let sel_id = self.selected_tree_thread_info().0;
                if !sel_id.is_empty() {
                    sel_id
                } else {
                    self.thread_store.active_thread_id.clone()
                }
            } else {
                self.thread_store.active_thread_id.clone()
            };
        let pane = if self.is_terminal_thread(&display_thread_id) {
            SelectionPane::Terminal
        } else {
            SelectionPane::Transcript
        };
        (pane, display_thread_id)
    }

    pub(super) fn effective_pane_rects(&self) -> PaneRects {
        if self.interaction.pane_rects.right_inner.is_some() {
            return self.interaction.pane_rects;
        }
        let Some(area) = self.interaction.last_frame_area else {
            return self.interaction.pane_rects;
        };
        if area.width == 0 || area.height == 0 {
            return PaneRects::default();
        }
        let (pane, display_thread_id) = self.visible_right_pane_target();
        let strip_h = if matches!(
            pane,
            SelectionPane::SubagentInspector | SelectionPane::TraceInspector
        ) {
            0
        } else {
            self.active_subagent_strip_height()
        };
        let show_composer = !self.active_is_terminal()
            && !self.active_is_group()
            && !self.is_group_thread(&display_thread_id)
            && pane == SelectionPane::Transcript;
        let mut layout = crate::render::compute_app_layout(self, area, strip_h, !show_composer);
        if show_composer && layout.composer_area.height > 0 {
            let composer_w = crate::render::composer_text_width(layout.composer_area.width) as usize;
            let visual_rows = crate::render::layout_composer_visual_rows(
                &self.composer.input_buffer,
                self.composer.cursor_position,
                (composer_w > 0).then_some(composer_w),
            )
            .rows
            .len()
            .max(1) as u16;
            crate::render::apply_composer_auto_grow(&mut layout, visual_rows);
        }
        let tree_inner = if self.ui_prefs.sidebar_hidden
            || layout.tree_area.width <= 2
            || layout.tree_area.height <= 2
        {
            None
        } else {
            let inner_x = layout.tree_area.x + 1;
            let mut inner_y = layout.tree_area.y + 1;
            let inner_w = layout.tree_area.width - 2;
            let mut inner_h = layout.tree_area.height - 2;
            if self.worktree_panel.sidebar_view == SidebarView::Worktrees
                && (self.worktree_panel.worktree_filter_active || !self.worktree_panel.worktree_filter_query.is_empty())
                && inner_h >= 2
            {
                inner_y += 1;
                inner_h -= 1;
            }
            if inner_h >= 2 {
                inner_h -= 1;
            }
            (inner_w > 0 && inner_h > 0).then_some(Rect::new(inner_x, inner_y, inner_w, inner_h))
        };
        let right_inner = {
            let rx = if self.ui_prefs.sidebar_hidden {
                layout.transcript_area.x
            } else {
                layout.transcript_area.x + 1
            };
            let rw = if self.ui_prefs.sidebar_hidden {
                layout.transcript_area.width
            } else {
                layout.transcript_area.width.saturating_sub(2)
            };
            let ry = layout.transcript_area.y + 1;
            let rh = layout.transcript_area.height.saturating_sub(2);
            (rw > 0 && rh > 0).then_some(Rect::new(rx, ry, rw, rh))
        };
        let composer_inner = if show_composer
            && layout.composer_area.width > 2
            && layout.composer_area.height > 2
        {
            Some(Rect::new(
                layout.composer_area.x + 1,
                layout.composer_area.y + 1,
                layout.composer_area.width - 2,
                layout.composer_area.height - 2,
            ))
        } else {
            None
        };
        PaneRects {
            tree_inner,
            right_inner,
            composer_inner,
        }
    }

    fn scroll_y_for_pane(&self, pane: SelectionPane) -> usize {
        match pane {
            SelectionPane::Terminal => 0,
            SelectionPane::Transcript => self.interaction.last_transcript_scroll_y,
            SelectionPane::WorktreeDiff => self.worktree_panel.worktree_diff_scroll,
            SelectionPane::SubagentInspector => self.interaction.subagent_inspector_scroll.scroll_y,
            SelectionPane::TraceInspector => self
                .interaction
                .trace_inspector
                .as_ref()
                .map_or(0, |t| t.scroll_y),
            SelectionPane::SideQuestion => self
                .interaction
                .side_question_modal_hit_map
                .as_ref()
                .map_or(0, |h| h.scroll_y as usize),
        }
    }

    pub(super) fn line_trimmed_end_col(line: &Line<'_>, is_hard_ended: bool) -> Option<usize> {
        let raw = line_plain_text(line);
        let effective = if is_hard_ended {
            raw.trim_end_matches(' ')
        } else {
            raw.as_str()
        };
        let width = Span::raw(effective).width();
        (width > 0).then_some(width - 1)
    }

    pub(super) fn pty_row_effective_len(row: &[PtyCell], is_wrapped: bool) -> usize {
        if is_wrapped {
            return row.len();
        }
        let Some(last_content) = row.iter().rposition(|cell| {
            !cell.is_wide_continuation
                && !cell.contents.is_empty()
                && !cell.contents.chars().all(|c| c == ' ')
        }) else {
            return 0;
        };
        let mut len = last_content + 1;
        while row.get(len).is_some_and(|cell| cell.is_wide_continuation) {
            len += 1;
        }
        len
    }

    pub(super) fn pty_row_text_for_word_bounds(row: &[PtyCell], is_wrapped: bool) -> String {
        let effective_len = Self::pty_row_effective_len(row, is_wrapped);
        let mut out = String::new();
        for cell in row.iter().take(effective_len) {
            if cell.is_wide_continuation {
                continue;
            }
            if cell.contents.is_empty() || Span::raw(cell.contents.as_str()).width() == 0 {
                out.push(' ');
            } else {
                out.push_str(&cell.contents);
            }
        }
        out
    }

    pub(super) fn extract_selection_text_with_lines(
        &self,
        sel: &PaneSelection,
        display_thread_id: &str,
        lines: &[Line<'static>],
        meta: &[LineMeta],
    ) -> String {
        let (start, end) = sel.ordered();
        match sel.pane {
            SelectionPane::Terminal => {
                let snap_opt = self
                    .interaction.frozen_pty_snapshot
                    .as_ref()
                    .filter(|(tid, _)| tid == display_thread_id)
                    .map(|(_, s)| s)
                    .or_else(|| self.thread_store.pty_screens.get(display_thread_id));
                let Some(snap) = snap_opt else {
                    return String::new();
                };
                extract_pty_selection(&snap.cells, &snap.row_wrapped, start, end)
            }
            SelectionPane::Transcript
            | SelectionPane::WorktreeDiff
            | SelectionPane::SubagentInspector
            | SelectionPane::TraceInspector
            | SelectionPane::SideQuestion => {
                extract_lines_selection(lines, meta, start, end)
            }
        }
    }

    fn clamp_to_right_content(&self, right_inner: Rect, pane: SelectionPane, pos: Position) -> (usize, usize) {
        clamp_pos_to_content(right_inner, self.scroll_y_for_pane(pane), pos)
    }

    fn update_drag_selection(&mut self, right_inner: Option<Rect>, pos: Position) -> bool {
        let Some(right_inner) = right_inner.filter(|r| r.width > 0 && r.height > 0) else {
            self.clear_pane_selection();
            return false;
        };
        let Some(pane) = self.interaction.pane_selection.as_ref().map(|s| s.pane) else {
            return false;
        };
        let focus = self.clamp_to_right_content(right_inner, pane, pos);
        let meta = std::mem::take(&mut self.interaction.last_rendered_meta);
        self.apply_drag_focus_to_selection(focus, pos, &meta);
        self.interaction.last_rendered_meta = meta;
        true
    }

    fn finish_drag_selection(
        &mut self,
        right_inner: Option<Rect>,
        pos: Position,
        modifiers: KeyModifiers,
    ) -> bool {
        let Some(mut sel) = self.interaction.pane_selection.take() else {
            self.interaction.frozen_pty_snapshot = None;
            return false;
        };
        if let Some(right_inner) = right_inner.filter(|r| r.width > 0 && r.height > 0) {
            sel.focus = self.clamp_to_right_content(right_inner, sel.pane, pos);
        }
        sel.dragging = false;
        if sel.press_pos.is_some_and(|p| p != (pos.x, pos.y)) || sel.focus != sel.anchor {
            sel.drag_moved = true;
        }
        sel.cell_cols = resolve_table_cell_cols_for_pane(
            sel.pane,
            &self.interaction.last_rendered_meta,
            sel.anchor,
            sel.focus,
        );
        let click_count = self.interaction.last_click_info.map(|(_, _, _, count)| count);
        if !sel.drag_moved {
            self.interaction.frozen_pty_snapshot = None;
            if right_inner.is_some_and(|r| r.contains(pos)) {
                let (pane, display_thread_id) = self.visible_right_pane_target();
                if pane == SelectionPane::Terminal && display_thread_id == self.thread_store.active_thread_id {
                    self.set_focus(FocusedPane::Terminal);
                } else if pane != SelectionPane::Terminal
                    && sel.pane == pane
                    && !self.is_queued_strip_hit_at(pos)
                {
                    let meta = std::sync::Arc::clone(&self.interaction.last_rendered_meta);
                    let _ = self.maybe_queue_link_click(&meta, sel.anchor, modifiers, click_count);
                }
            }
            return true;
        }
        let (_, display_thread_id) = self.visible_right_pane_target();
        let lines = std::mem::take(&mut self.interaction.last_rendered_lines);
        let meta = std::mem::take(&mut self.interaction.last_rendered_meta);
        self.finalize_drag_selection_text(sel, &display_thread_id, &lines, &meta);
        self.interaction.last_rendered_lines = lines;
        self.interaction.last_rendered_meta = meta;
        true
    }

    fn handle_right_pane_press(&mut self, pos: Position, right_inner: Rect) -> bool {
        if self.is_control_tower_visible() {
            return self.handle_control_tower_press(pos);
        }
        if self.is_race_scorecard_visible() {
            return self.handle_race_scorecard_press(pos);
        }
        if self.is_snapshots_visible() {
            return self.handle_snapshots_timeline_press(pos);
        }
        let (pane, display_thread_id) = self.visible_right_pane_target();
        if !matches!(
            pane,
            SelectionPane::WorktreeDiff
                | SelectionPane::SubagentInspector
                | SelectionPane::TraceInspector
        ) && self.is_group_thread(&display_thread_id)
        {
            self.clear_pane_selection();
            return true;
        }

        let scroll_y = self.scroll_y_for_pane(pane);
        let lines = std::mem::take(&mut self.interaction.last_rendered_lines);
        let meta = std::mem::take(&mut self.interaction.last_rendered_meta);
        self.begin_pane_press_selection(super::mouse_selection::PaneSelectionPress {
            pane,
            display_thread_id: &display_thread_id,
            pos,
            inner: right_inner,
            scroll_y,
            lines: &lines,
            meta: &meta,
        });
        self.interaction.last_rendered_lines = lines;
        self.interaction.last_rendered_meta = meta;
        true
    }

    pub(super) fn handle_tree_left_press(&mut self, pos: Position, tree_inner: Rect) {
        self.clear_pane_selection();
        self.focus_tree();
        let rel_row = usize::from(pos.y - tree_inner.y);
        if self.worktree_panel.sidebar_view == SidebarView::Worktrees {
            let row_idx = self.worktree_panel.worktree_scroll_offset + rel_row;
            let row_count = self.visible_worktree_rows().len();
            if row_idx < row_count {
                self.worktree_panel.worktree_selected_idx = row_idx;
                self.maybe_fetch_selected_worktree_diff(false);
            }
        } else {
            if self.thread_store.tree.nodes.is_empty() && !self.thread_store.threads.is_empty() {
                crate::runner::rebuild_tree_nodes(self);
            }
            let row_idx = (self.thread_store.tree.scroll_offset as usize) + rel_row;
            if let Some(node_idx) = self
                .thread_store.tree
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| !matches!(n, TreeNode::Anchor(_)))
                .nth(row_idx)
                .map(|(idx, _)| idx)
            {
                let clicked_node = self.thread_store.tree.nodes.get(node_idx).cloned();
                let was_selected = self.thread_store.tree.selected_index() == Some(node_idx);
                self.thread_store.tree.select_index(node_idx);
                match clicked_node {
                    Some(TreeNode::SubagentGroup {
                        parent_thread_id, ..
                    }) => {
                        self.toggle_subagent_group_expand(&parent_thread_id);
                    }
                    Some(TreeNode::Subagent {
                        parent_thread_id,
                        subagent_id,
                        ..
                    }) => {
                        self.inspect_subagent(parent_thread_id, subagent_id);
                    }
                    _ => {
                        self.close_all_right_pane_previews();
                        let (sel_id, _) = self.selected_tree_thread_info();
                        if was_selected
                            && self.is_group_thread(&sel_id)
                            && self.thread_has_children(&sel_id)
                        {
                            self.toggle_tree_fold(&sel_id);
                        }
                        self.maybe_request_pty_snapshot(&sel_id);
                    }
                }
            }
        }
    }

    pub(super) fn try_handle_queued_strip_left_press(&mut self, pos: Position) -> bool {
        let Some(hit_map) = self.interaction.queued_strip_hit_map.clone() else {
            return false;
        };
        if hit_map.thread_id != self.thread_store.active_thread_id || !hit_map.area.contains(pos) {
            return false;
        }
        if hit_map.resume_rect.is_some_and(|r| r.contains(pos)) {
            self.clear_pane_selection();
            return self.resume_turn_queue_for(&hit_map.thread_id);
        }
        if let Some(item) = hit_map.items.iter().find(|i| i.rect.contains(pos)) {
            self.clear_pane_selection();
            return self.pop_queued_prompt_by_id(&hit_map.thread_id, &item.queue_id);
        }
        false
    }

    fn handle_left_press(
        &mut self,
        pos: Position,
        rects: PaneRects,
        modifiers: KeyModifiers,
    ) -> bool {
        if let Some(tree_inner) = rects.tree_inner {
            if tree_inner.contains(pos) {
                self.handle_tree_left_press(pos, tree_inner);
                return true;
            }
        }

        if self.try_handle_queued_strip_left_press(pos) {
            return true;
        }

        if let Some(composer_inner) = rects.composer_inner {
            if composer_inner.contains(pos) {
                self.clear_pane_selection();
                if !self.active_is_terminal() && !self.active_is_group() {
                    self.set_focus(FocusedPane::Composer);
                }
                return true;
            }
        }

        if let Some(right_inner) = rects.right_inner {
            if right_inner.contains(pos) {
                let handled = self.handle_right_pane_press(pos, right_inner);
                if modifiers != KeyModifiers::NONE {
                    self.interaction.last_click_info = None;
                }
                return handled;
            }
        }

        self.clear_pane_selection();
        false
    }

    fn handle_middle_press(&mut self, pos: Position, rects: PaneRects) -> bool {
        if rects.composer_inner.is_some_and(|r| r.contains(pos))
            && !self.active_is_terminal()
            && !self.active_is_group()
        {
            self.set_focus(FocusedPane::Composer);
        } else if rects.right_inner.is_some_and(|r| r.contains(pos)) {
            let (pane, display_thread_id) = self.visible_right_pane_target();
            if pane == SelectionPane::Terminal && display_thread_id == self.thread_store.active_thread_id {
                self.set_focus(FocusedPane::Terminal);
            }
        }

        self.paste_primary_or_clipboard()
    }

    fn handle_mouse_scroll(&mut self, pos: Position, rects: PaneRects, is_up: bool) -> bool {
        let delta: isize = if is_up { 3 } else { -3 };
        let over_tree_pane = self.interaction.focused_pane == FocusedPane::Tree
            && if let Some(right_inner) = rects.right_inner {
                !right_inner.contains(pos)
            } else {
                self.interaction.last_frame_area.is_none_or(|area| {
                    if self.ui_prefs.sidebar_hidden || area.width == 0 || area.height == 0 {
                        false
                    } else {
                        let strip_h = self.active_subagent_strip_height();
                        let composer_hidden = self.active_is_terminal()
                            || self.active_is_group()
                            || (self.interaction.focused_pane == FocusedPane::Tree
                                && !self.ui_prefs.sidebar_hidden
                                && self.worktree_panel.sidebar_view == SidebarView::Worktrees);
                        let mut layout =
                            crate::render::compute_app_layout(self, area, strip_h, composer_hidden);
                        if !composer_hidden && layout.composer_area.height > 0 {
                            let composer_w =
                                crate::render::composer_text_width(layout.composer_area.width)
                                    as usize;
                            let visual_rows = crate::render::layout_composer_visual_rows(
                                &self.composer.input_buffer,
                                self.composer.cursor_position,
                                (composer_w > 0).then_some(composer_w),
                            )
                            .rows
                            .len()
                            .max(1) as u16;
                            crate::render::apply_composer_auto_grow(&mut layout, visual_rows);
                        }
                        !layout.transcript_area.contains(pos)
                    }
                })
            };

        if self.interaction.focused_pane == FocusedPane::Tree
            && !self.ui_prefs.sidebar_hidden
            && self.worktree_panel.sidebar_view == SidebarView::Worktrees
            && !over_tree_pane
        {
            if is_up {
                self.worktree_panel.worktree_diff_scroll = self.worktree_panel.worktree_diff_scroll.saturating_sub(3);
            } else {
                self.worktree_panel.worktree_diff_scroll = self
                    .worktree_panel.worktree_diff_scroll
                    .saturating_add(3)
                    .min(self.worktree_panel.worktree_diff_max_scroll);
            }
            return true;
        }

        if over_tree_pane {
            return self.handle_tree_scroll(is_up);
        }

        if self.is_control_tower_visible() {
            if is_up {
                self.scroll_control_tower_up(3);
            } else {
                self.scroll_control_tower_down(3);
            }
            return true;
        }
        if self.is_race_scorecard_visible() {
            if is_up {
                self.scroll_race_scorecard_up(3);
            } else {
                self.scroll_race_scorecard_down(3);
            }
            return true;
        }
        if self.is_snapshots_visible() {
            if is_up {
                self.scroll_snapshots_timeline_up(3);
            } else {
                self.scroll_snapshots_timeline_down(3);
            }
            return true;
        }

        let (pane, display_thread_id) = self.visible_right_pane_target();
        if pane == SelectionPane::SubagentInspector {
            if is_up {
                self.scroll_subagent_inspector_up(3);
            } else {
                self.scroll_subagent_inspector_down(3);
            }
            return true;
        }
        if pane == SelectionPane::TraceInspector {
            if is_up {
                self.scroll_trace_inspector_up(3);
            } else {
                self.scroll_trace_inspector_down(3);
            }
            return true;
        }
        if self.is_group_thread(&display_thread_id) {
            let vp = self.transcript_viewport_mut(&display_thread_id);
            if is_up {
                vp.scroll_up(3);
            } else {
                vp.scroll_down(3);
            }
            return true;
        }
        if pane == SelectionPane::Terminal {
            self.pending_actions.push_back(AppAction::PtyScroll {
                thread_id: display_thread_id,
                delta,
            });
        } else if is_up {
            self.scroll_target_transcript(TranscriptScroll::Up(3));
        } else {
            self.scroll_target_transcript(TranscriptScroll::Down(3));
        }
        true
    }

    pub(super) fn handle_tree_scroll(&mut self, is_up: bool) -> bool {
        if self.worktree_panel.sidebar_view == SidebarView::Worktrees {
            let row_count = self.visible_worktree_rows().len();
            if row_count > 0 {
                let prev = self.worktree_panel.worktree_selected_idx;
                if is_up {
                    self.worktree_panel.worktree_selected_idx = self.worktree_panel.worktree_selected_idx.saturating_sub(1);
                } else if self.worktree_panel.worktree_selected_idx + 1 < row_count {
                    self.worktree_panel.worktree_selected_idx += 1;
                }
                if self.worktree_panel.worktree_selected_idx != prev {
                    self.clear_pane_selection();
                }
                self.maybe_fetch_selected_worktree_diff(false);
            }
            return true;
        }
        let prev = self.thread_store.tree.selected_index();
        if is_up {
            self.thread_store.tree.select_previous();
        } else {
            self.thread_store.tree.select_next();
        }
        if self.thread_store.tree.selected_index() != prev {
            self.clear_pane_selection();
            self.reset_trace_inspector_state();
            self.reset_stage_overlays();
            let landed_node = self
                .thread_store
                .tree
                .selected_index()
                .and_then(|idx| self.thread_store.tree.nodes.get(idx))
                .cloned();
            match landed_node {
                Some(TreeNode::Subagent {
                    parent_thread_id,
                    subagent_id,
                    ..
                }) => {
                    self.inspect_subagent(parent_thread_id, subagent_id);
                }
                _ => {
                    self.clear_inspected_subagent();
                }
            }
        }
        let (sel_id, _) = self.selected_tree_thread_info();
        self.maybe_request_pty_snapshot(&sel_id);
        true
    }

    pub(super) fn handle_settings_modal_mouse(&mut self, mouse: MouseEvent) -> Option<bool> {
        if self.top_modal() != Some(super::types::ActiveModal::Settings) {
            return None;
        }
        let hit_map = self.interaction.settings_modal_hit_map?;
        let pos = Position::new(mouse.column, mouse.row);
        let handled = match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if !hit_map.popup_area.contains(pos) {
                    self.close_settings_modal_reverting();
                    true
                } else if hit_map.prev_tab_rect.contains(pos) {
                    let prev = self
                        .modals
                        .settings()
                        .map(|p| p.active_tab.prev())
                        .unwrap_or(SettingsModalTab::Themes);
                    self.switch_settings_modal_tab(prev);
                    true
                } else if hit_map.next_tab_rect.contains(pos) {
                    let next = self
                        .modals
                        .settings()
                        .map(|p| p.active_tab.next())
                        .unwrap_or(SettingsModalTab::Themes);
                    self.switch_settings_modal_tab(next);
                    true
                } else if let Some((tab, _)) = hit_map
                    .tab_rects
                    .iter()
                    .find(|(_, rect)| rect.contains(pos))
                    .copied()
                {
                    self.switch_settings_modal_tab(tab);
                    true
                } else if hit_map.list_area.contains(pos) {
                    let row = usize::from(pos.y - hit_map.list_area.y) + hit_map.scroll_offset;
                    if row < hit_map.item_count {
                        let active_tab = self
                            .modals
                            .settings()
                            .map(|p| p.active_tab)
                            .unwrap_or(SettingsModalTab::Themes);
                        match active_tab {
                            SettingsModalTab::Themes => {
                                let already_selected = self
                                    .modals
                                    .settings()
                                    .is_some_and(|p| p.selected_idx == row);
                                if already_selected {
                                    self.confirm_selected_theme();
                                } else {
                                    self.preview_theme_at(row);
                                }
                            }
                            SettingsModalTab::Colors => {
                                if let Some(token_idx) = crate::theme::color_row_token_index(row) {
                                    let (already_selected, editing) = self
                                        .modals
                                        .settings()
                                        .map(|p| {
                                            (p.color_selected == token_idx, p.color_input.is_some())
                                        })
                                        .unwrap_or((false, false));
                                    if already_selected {
                                        if !editing {
                                            self.cycle_selected_color_swatch();
                                        }
                                    } else if let Some(picker) = self.modals.settings_mut() {
                                        picker.color_input = None;
                                        picker.color_error = None;
                                        picker.color_selected = token_idx;
                                    }
                                }
                            }
                            SettingsModalTab::Settings => {
                                if let Some(picker) = self.modals.settings_mut() {
                                    picker.settings_selected = row;
                                }
                                self.toggle_setting_at(row);
                                self.interaction.settings_modal_hit_map = None;
                            }
                        }
                    }
                    true
                } else {
                    true
                }
            }
            MouseEventKind::Down(MouseButton::Right) if hit_map.popup_area.contains(pos) => {
                let next = self
                    .modals
                    .settings()
                    .map(|p| p.active_tab.next())
                    .unwrap_or(SettingsModalTab::Themes);
                self.switch_settings_modal_tab(next);
                true
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                if hit_map.popup_area.contains(pos) =>
            {
                let is_up = matches!(mouse.kind, MouseEventKind::ScrollUp);
                if !self.modals.settings().is_some_and(|p| p.color_input.is_some()) {
                    self.interaction.settings_modal_hit_map = None;
                }
                self.step_settings_modal_selection(is_up);
                true
            }
            _ => false,
        };
        Some(handled)
    }

    pub fn handle_mouse_event(&mut self, mouse: MouseEvent) -> bool {
        self.sync_focus_in();
        if self.interaction.suppress_drag_until_up {
            match mouse.kind {
                MouseEventKind::Drag(MouseButton::Left) => {
                    self.sync_focus_out();
                    return true;
                }
                MouseEventKind::Up(MouseButton::Left) => {
                    self.interaction.suppress_drag_until_up = false;
                    self.sync_focus_out();
                    return true;
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    self.interaction.suppress_drag_until_up = false;
                }
                _ => {}
            }
        }

        let top_modal = self.top_modal();
        if let Some(handled) = self.handle_active_modal_mouse(mouse) {
            if !matches!(
                top_modal,
                Some(super::types::ActiveModal::Help | super::types::ActiveModal::SideQuestion)
            ) {
                self.clear_pane_selection_dragging();
            }
            self.sync_focus_out();
            return handled;
        }

        if self.split.is_split() {
            let handled = self.handle_split_mouse_event(mouse);
            self.sync_focus_out();
            return handled;
        }

        let rects = self.effective_pane_rects();
        let pos = Position::new(mouse.column, mouse.row);
        let is_dragging = self.interaction.pane_selection.as_ref().is_some_and(|s| s.dragging);

        if is_dragging {
            match mouse.kind {
                MouseEventKind::Drag(MouseButton::Left) => {
                    let handled = self.update_drag_selection(rects.right_inner, pos);
                    self.sync_focus_out();
                    return handled;
                }
                MouseEventKind::Up(MouseButton::Left) => {
                    let handled = self.finish_drag_selection(rects.right_inner, pos, mouse.modifiers);
                    self.sync_focus_out();
                    return handled;
                }
                _ => {}
            }
        }

        if !is_dragging
            && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Right))
            && !self.has_active_modal()
            && self.has_copyable_selection()
        {
            let copied = self.copy_active_selection();
            self.sync_focus_out();
            return copied;
        }

        if !is_dragging
            && self.interaction.focused_pane == FocusedPane::Terminal
            && self.active_is_terminal()
            && !self.is_terminal_exited(&self.thread_store.active_thread_id)
            && !mouse.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT)
        {
            if let Some(right_inner) = rects.right_inner {
                if right_inner.contains(pos) {
                    if let Some(handled) = self.try_forward_pty_mouse(right_inner, mouse) {
                        self.sync_focus_out();
                        return handled;
                    }
                }
            }
        }

        if matches!(
            mouse.kind,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        ) {
            let is_up = matches!(mouse.kind, MouseEventKind::ScrollUp);
            let handled = self.handle_mouse_scroll(pos, rects, is_up);
            self.sync_focus_out();
            return handled;
        }

        let handled = match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.handle_left_press(pos, rects, mouse.modifiers)
            }
            MouseEventKind::Down(MouseButton::Middle) => self.handle_middle_press(pos, rects),
            _ => false,
        };
        self.sync_focus_out();
        handled
    }
}

#[cfg(test)]
#[path = "mouse_tests.rs"]
mod tests;
