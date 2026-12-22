use std::sync::Arc;

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::text::Line;

use crate::markdown::LineMeta;
use crate::selection::{selection_thread_id, PaneSelection, SelectionPane};
use crate::split::{
    ratio_from_offset, snap_row_ratio_to_neighbor, DividerDragState, SplitDividerHit,
    SplitDividerKind, SplitLayout, SplitPaneHit, SplitPaneKind, DEFAULT_SPLIT_RATIO_PERMILLE,
    MIN_SPLIT_PANE_HEIGHT, MIN_SPLIT_PANE_WIDTH,
};
use crate::status::now_epoch_ms;

use super::mouse_selection::{
    clamp_pos_to_content, next_click_count, resolve_table_cell_cols_for_pane,
};
use super::types::{App, AppAction, FocusedPane, SidebarView};

fn hit_test_divider(dividers: &[SplitDividerHit], pos: Position) -> Option<&SplitDividerHit> {
    dividers
        .iter()
        .find(|hit| hit.kind == SplitDividerKind::CrossSection && hit.rect.contains(pos))
        .or_else(|| dividers.iter().find(|hit| hit.rect.contains(pos)))
}

impl App {
    pub(super) fn select_word_in_content(
        &mut self,
        pane: SelectionPane,
        display_thread_id: &str,
        content_row: usize,
        local_col: usize,
        lines: &[Line<'static>],
        meta: &[LineMeta],
    ) {
        let resolved = match pane {
            SelectionPane::Terminal => self
                .interaction.frozen_pty_snapshot
                .as_ref()
                .filter(|(tid, _)| tid == display_thread_id)
                .map(|(_, s)| s)
                .or_else(|| self.thread_store.pty_screens.get(display_thread_id))
                .and_then(|snap| {
                    let row = snap.cells.get(content_row)?;
                    let is_wrapped = snap.row_wrapped.get(content_row).copied().unwrap_or(false);
                    let text = Self::pty_row_text_for_word_bounds(row, is_wrapped);
                    crate::selection::word_bounds_at(&text, local_col)
                        .map(|(ws, we)| ((content_row, ws), (content_row, we), None))
                }),
            SelectionPane::Transcript
            | SelectionPane::WorktreeDiff
            | SelectionPane::SubagentInspector
            | SelectionPane::TraceInspector
            | SelectionPane::SideQuestion => {
                crate::selection::resolve_double_click_selection(lines, meta, content_row, local_col)
            }
        };

        let Some((start, end, cell_cols)) = resolved else {
            self.interaction.pane_selection = None;
            self.interaction.frozen_pty_snapshot = None;
            self.split.selection_slot = None;
            return;
        };

        let mut sel = PaneSelection {
            pane,
            thread_id: selection_thread_id(pane, display_thread_id),
            anchor: start,
            focus: end,
            dragging: false,
            drag_moved: false,
            press_pos: None,
            cell_cols,
            selected_text: None,
        };
        let text = self.extract_selection_text_with_lines(&sel, display_thread_id, lines, meta);
        self.interaction.frozen_pty_snapshot = None;
        if text.is_empty() {
            self.interaction.pane_selection = None;
            self.split.selection_slot = None;
        } else {
            sel.selected_text = Some(text);
            self.interaction.pane_selection = Some(sel);
        }
    }

    pub(super) fn select_line_in_content(
        &mut self,
        pane: SelectionPane,
        display_thread_id: &str,
        content_row: usize,
        local_col: usize,
        lines: &[Line<'static>],
        meta: &[LineMeta],
    ) {
        if pane != SelectionPane::Terminal {
            if meta.get(content_row).is_some_and(|m| m.is_fence_chrome) {
                self.interaction.pane_selection = None;
                self.interaction.frozen_pty_snapshot = None;
                self.split.selection_slot = None;
                return;
            }
            if let Some((cell_idx, col_start, col_end)) = meta
                .get(content_row)
                .and_then(|m| m.table_row.as_deref())
                .and_then(|tr| {
                    tr.cells
                        .iter()
                        .enumerate()
                        .find(|(_, c)| local_col >= c.col_start && local_col <= c.col_end)
                        .map(|(idx, c)| (idx, c.col_start, c.col_end))
                })
            {
                let mut first_row = content_row;
                while first_row > 0
                    && meta
                        .get(first_row)
                        .and_then(|m| m.table_row.as_deref())
                        .is_some_and(|tr| tr.is_continuation)
                {
                    let prev_matches = meta
                        .get(first_row - 1)
                        .and_then(|m| m.table_row.as_deref())
                        .and_then(|tr| tr.cells.get(cell_idx))
                        .is_some_and(|c| c.col_start == col_start && c.col_end == col_end);
                    if !prev_matches {
                        break;
                    }
                    first_row -= 1;
                }
                let mut last_row = content_row;
                while let Some(next_tr) = meta.get(last_row + 1).and_then(|m| m.table_row.as_deref())
                {
                    if !next_tr.is_continuation
                        || !next_tr
                            .cells
                            .get(cell_idx)
                            .is_some_and(|c| c.col_start == col_start && c.col_end == col_end)
                    {
                        break;
                    }
                    last_row += 1;
                }
                let mut sel = PaneSelection {
                    pane,
                    thread_id: selection_thread_id(pane, display_thread_id),
                    anchor: (first_row, col_start),
                    focus: (last_row, col_end),
                    dragging: false,
                    drag_moved: false,
                    press_pos: None,
                    cell_cols: Some((col_start, col_end)),
                    selected_text: None,
                };
                let text =
                    self.extract_selection_text_with_lines(&sel, display_thread_id, lines, meta);
                self.interaction.frozen_pty_snapshot = None;
                if text.is_empty() {
                    self.interaction.pane_selection = None;
                    self.split.selection_slot = None;
                } else {
                    sel.selected_text = Some(text);
                    self.interaction.pane_selection = Some(sel);
                }
                return;
            }
        }

        let end_col = match pane {
            SelectionPane::Terminal => self
                .interaction.frozen_pty_snapshot
                .as_ref()
                .filter(|(tid, _)| tid == display_thread_id)
                .map(|(_, s)| s)
                .or_else(|| self.thread_store.pty_screens.get(display_thread_id))
                .and_then(|snap| {
                    let row = snap.cells.get(content_row)?;
                    let is_wrapped = snap.row_wrapped.get(content_row).copied().unwrap_or(false);
                    let len = Self::pty_row_effective_len(row, is_wrapped);
                    (len > 0).then_some(len - 1)
                }),
            SelectionPane::Transcript
            | SelectionPane::WorktreeDiff
            | SelectionPane::SubagentInspector
            | SelectionPane::TraceInspector
            | SelectionPane::SideQuestion => {
                lines.get(content_row).and_then(|line| {
                    let is_hard_ended = !meta.get(content_row + 1).is_some_and(|m| m.soft_wrapped);
                    Self::line_trimmed_end_col(line, is_hard_ended)
                })
            }
        };

        let start_col = if pane == SelectionPane::Terminal {
            0
        } else {
            meta.get(content_row).map_or(0, |m| m.gutter_prefix_cols)
        };
        let Some(line_end) = end_col.filter(|&end| start_col <= end) else {
            self.interaction.pane_selection = None;
            self.interaction.frozen_pty_snapshot = None;
            self.split.selection_slot = None;
            return;
        };

        let mut sel = PaneSelection {
            pane,
            thread_id: selection_thread_id(pane, display_thread_id),
            anchor: (content_row, start_col),
            focus: (content_row, line_end),
            dragging: false,
            drag_moved: false,
            press_pos: None,
            cell_cols: None,
            selected_text: None,
        };
        let text = self.extract_selection_text_with_lines(&sel, display_thread_id, lines, meta);
        self.interaction.frozen_pty_snapshot = None;
        if text.is_empty() {
            self.interaction.pane_selection = None;
            self.split.selection_slot = None;
        } else {
            sel.selected_text = Some(text);
            self.interaction.pane_selection = Some(sel);
        }
    }

    fn effective_split_hits(&self) -> Vec<SplitPaneHit> {
        let stage_preview_active = self.is_stage_preview_active();
        let expected_count = self.split.visible_pane_count(stage_preview_active);
        if !self.split.rendered_panes.is_empty() && self.split.rendered_panes.len() == expected_count {
            return self.split.rendered_panes.clone();
        }
        let Some(area) = self.interaction.last_frame_area else {
            return Vec::new();
        };
        if area.width == 0 || area.height == 0 {
            return Vec::new();
        }
        let layout = crate::render::compute_app_layout(self, area, 0, true);
        let slots = self
            .split
            .compute_split_rects_with_preview(layout.transcript_area, stage_preview_active);
        let stage_slot_id = self.split.stage_slot_id();
        let show_subagent_on_stage =
            !self.is_worktree_diff_preview() && self.interaction.inspected_subagent.is_some();
        let show_trace_on_stage = !self.is_worktree_diff_preview()
            && !show_subagent_on_stage
            && self.interaction.trace_inspector.is_some();
        let show_tower_on_stage = !self.is_worktree_diff_preview()
            && !show_subagent_on_stage
            && !show_trace_on_stage
            && self.interaction.control_tower.is_some();
        let show_race_on_stage = !self.is_worktree_diff_preview()
            && !show_subagent_on_stage
            && !show_trace_on_stage
            && !show_tower_on_stage
            && self.interaction.race_scorecard.is_some();
        let show_snapshots_on_stage = !self.is_worktree_diff_preview()
            && !show_subagent_on_stage
            && !show_trace_on_stage
            && !show_tower_on_stage
            && !show_race_on_stage
            && self.interaction.snapshots_timeline.is_some();
        slots
            .into_iter()
            .map(|slot| {
                let is_subagent_stage = show_subagent_on_stage && slot.slot_id == stage_slot_id;
                let is_trace_stage = show_trace_on_stage && slot.slot_id == stage_slot_id;
                let is_tower_stage = show_tower_on_stage && slot.slot_id == stage_slot_id;
                let is_race_stage = show_race_on_stage && slot.slot_id == stage_slot_id;
                let is_snapshots_stage = show_snapshots_on_stage && slot.slot_id == stage_slot_id;
                let tid = if is_subagent_stage
                    || is_trace_stage
                    || is_tower_stage
                    || is_race_stage
                    || is_snapshots_stage
                {
                    None
                } else {
                    slot.thread_id.clone()
                };
                let kind = if is_subagent_stage {
                    SplitPaneKind::SubagentInspector
                } else if is_trace_stage {
                    SplitPaneKind::TraceInspector
                } else if is_tower_stage {
                    SplitPaneKind::StageView(crate::stage_views::StageViewId::ControlTower)
                } else if is_race_stage {
                    SplitPaneKind::StageView(crate::stage_views::StageViewId::RaceScorecard)
                } else if is_snapshots_stage {
                    SplitPaneKind::StageView(crate::stage_views::StageViewId::Snapshots)
                } else {
                    match tid.as_deref() {
                        None => SplitPaneKind::EmptyStage,
                        Some(id) if self.is_group_thread(id) => SplitPaneKind::Group,
                        Some(id) if self.is_terminal_thread(id) => SplitPaneKind::Terminal,
                        Some(_) => SplitPaneKind::Agent,
                    }
                };
                let inner_w = slot.rect.width.saturating_sub(2);
                let inner_h = slot.rect.height.saturating_sub(2);
                let content_inner = (inner_w > 0 && inner_h > 0).then(|| {
                    Rect::new(slot.rect.x + 1, slot.rect.y + 1, inner_w, inner_h)
                });
                let scroll_y = if is_subagent_stage {
                    self.interaction.subagent_inspector_scroll.scroll_y
                } else if is_trace_stage {
                    self.interaction
                        .trace_inspector
                        .as_ref()
                        .map_or(0, |t| t.scroll_y)
                } else if is_tower_stage {
                    self.interaction
                        .control_tower
                        .as_ref()
                        .map_or(0, |t| t.scroll_y)
                } else if is_race_stage {
                    self.interaction
                        .race_scorecard
                        .as_ref()
                        .map_or(0, |r| r.scroll_y)
                } else if is_snapshots_stage {
                    self.interaction
                        .snapshots_timeline
                        .as_ref()
                        .map_or(0, |s| s.scroll_y)
                } else {
                    tid.as_deref()
                        .map(|id| self.transcript_viewport(id).scroll_offset())
                        .unwrap_or(0)
                };
                SplitPaneHit {
                    slot_id: slot.slot_id,
                    outer_rect: slot.rect,
                    content_inner,
                    composer_inner: None,
                    thread_id: tid,
                    kind,
                    is_pinned: slot.is_pinned,
                    is_focused: slot.is_focused,
                    is_preview: false,
                    scroll_y,
                    rendered_lines: Arc::new(Vec::new()),
                    rendered_meta: Arc::new(Vec::new()),
                }
            })
            .collect()
    }

    fn focus_split_slot_from_mouse(&mut self, hit: &SplitPaneHit) {
        if hit.is_preview {
            return;
        }
        if hit.kind.is_interactive_inspector() {
            self.split.focus_slot(hit.slot_id);
            self.set_focus(FocusedPane::Transcript);
            return;
        }
        self.close_all_right_pane_previews();
        let Some(ref tid) = hit.thread_id else {
            self.split.focus_slot(hit.slot_id);
            self.focus_tree();
            self.worktree_panel.sidebar_view = SidebarView::Grein;
            return;
        };
        if tid != &self.thread_store.active_thread_id {
            if self.request_activate_thread(tid, true) {
                self.split.focus_slot(hit.slot_id);
            }
        } else {
            self.split.focus_slot(hit.slot_id);
            if self.is_group_thread(tid) {
                self.focus_tree();
            } else if self.is_terminal_thread(tid) {
                self.set_focus(FocusedPane::Terminal);
            } else {
                self.set_focus(FocusedPane::Composer);
            }
        }
    }

    fn clamp_to_hit_content(hit: &SplitPaneHit, inner: Rect, pos: Position) -> (usize, usize) {
        let scroll_y = match hit.kind {
            SplitPaneKind::Terminal => 0,
            _ => hit.scroll_y,
        };
        clamp_pos_to_content(inner, scroll_y, pos)
    }

    fn update_split_drag_selection(&mut self, hits: &[SplitPaneHit], pos: Position) -> bool {
        let Some(slot_id) = self.split.selection_slot else {
            self.clear_pane_selection();
            return false;
        };
        let Some(hit) = hits.iter().find(|h| h.slot_id == slot_id) else {
            self.clear_pane_selection();
            return false;
        };
        let Some(inner) = hit.content_inner.filter(|r| r.width > 0 && r.height > 0) else {
            self.clear_pane_selection();
            return false;
        };
        let focus = Self::clamp_to_hit_content(hit, inner, pos);
        self.apply_drag_focus_to_selection(focus, pos, &hit.rendered_meta);
        true
    }

    fn finish_split_drag_selection(
        &mut self,
        hits: &[SplitPaneHit],
        pos: Position,
        modifiers: KeyModifiers,
    ) -> bool {
        let Some(mut sel) = self.interaction.pane_selection.take() else {
            self.interaction.frozen_pty_snapshot = None;
            self.split.selection_slot = None;
            return false;
        };
        let hit_opt = self
            .split
            .selection_slot
            .and_then(|sid| hits.iter().find(|h| h.slot_id == sid));
        let Some(hit) = hit_opt.cloned() else {
            self.interaction.frozen_pty_snapshot = None;
            self.split.selection_slot = None;
            return false;
        };
        if let Some(inner) = hit.content_inner.filter(|r| r.width > 0 && r.height > 0) {
            sel.focus = Self::clamp_to_hit_content(&hit, inner, pos);
        }
        sel.dragging = false;
        if sel.press_pos.is_some_and(|p| p != (pos.x, pos.y)) || sel.focus != sel.anchor {
            sel.drag_moved = true;
        }
        sel.cell_cols =
            resolve_table_cell_cols_for_pane(sel.pane, &hit.rendered_meta, sel.anchor, sel.focus);
        let click_count = self.interaction.last_click_info.map(|(_, _, _, count)| count);
        if !sel.drag_moved {
            self.interaction.frozen_pty_snapshot = None;
            self.split.selection_slot = None;
            if click_count == Some(1) && hit.content_inner.is_some_and(|r| r.contains(pos)) {
                let saved_click_info = self.interaction.last_click_info;
                self.focus_split_slot_from_mouse(&hit);
                if !self.has_active_modal() {
                    self.interaction.last_click_info = saved_click_info;
                }
                if !self.has_active_modal()
                    && !matches!(
                        hit.kind,
                        SplitPaneKind::Terminal | SplitPaneKind::EmptyStage | SplitPaneKind::Group
                    )
                    && !self.is_queued_strip_hit_at(pos)
                    && !self.maybe_queue_link_click(
                        &hit.rendered_meta,
                        sel.anchor,
                        modifiers,
                        click_count,
                    )
                    && self.maybe_copy_code_block_click(
                        &hit.rendered_meta,
                        sel.anchor,
                        modifiers,
                        click_count,
                    )
                {
                    self.trigger_copy_flash_for_slot(
                        FocusedPane::Transcript,
                        Some(hit.slot_id),
                        true,
                    );
                }
            }
            return true;
        }
        let tid = hit
            .thread_id
            .as_deref()
            .unwrap_or(&self.thread_store.active_thread_id)
            .to_string();
        self.finalize_drag_selection_text(sel, &tid, &hit.rendered_lines, &hit.rendered_meta);
        true
    }

    fn handle_split_scroll(&mut self, pos: Position, tree_inner: Option<Rect>, hits: &[SplitPaneHit], is_up: bool) -> bool {
        let delta: isize = if is_up { 3 } else { -3 };
        if let Some(hit) = hits.iter().find(|h| h.outer_rect.contains(pos)) {
            match hit.kind {
                SplitPaneKind::Terminal => {
                    if let Some(ref tid) = hit.thread_id {
                        self.pending_actions.push_back(AppAction::PtyScroll {
                            thread_id: tid.clone(),
                            delta,
                        });
                    }
                    return true;
                }
                SplitPaneKind::Agent | SplitPaneKind::Group => {
                    if let Some(ref tid) = hit.thread_id {
                        let vp = self.transcript_viewport_mut(tid);
                        if is_up {
                            vp.scroll_up(3);
                        } else {
                            vp.scroll_down(3);
                        }
                    }
                    return true;
                }
                SplitPaneKind::WorktreeDiff => {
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
                SplitPaneKind::SubagentInspector => {
                    if is_up {
                        self.scroll_subagent_inspector_up(3);
                    } else {
                        self.scroll_subagent_inspector_down(3);
                    }
                    return true;
                }
                SplitPaneKind::TraceInspector => {
                    if is_up {
                        self.scroll_trace_inspector_up(3);
                    } else {
                        self.scroll_trace_inspector_down(3);
                    }
                    return true;
                }
                SplitPaneKind::StageView(crate::stage_views::StageViewId::ControlTower) => {
                    if is_up {
                        self.scroll_control_tower_up(3);
                    } else {
                        self.scroll_control_tower_down(3);
                    }
                    return true;
                }
                SplitPaneKind::StageView(crate::stage_views::StageViewId::RaceScorecard) => {
                    if is_up {
                        self.scroll_race_scorecard_up(3);
                    } else {
                        self.scroll_race_scorecard_down(3);
                    }
                    return true;
                }
                SplitPaneKind::StageView(crate::stage_views::StageViewId::Snapshots) => {
                    if is_up {
                        self.scroll_snapshots_timeline_up(3);
                    } else {
                        self.scroll_snapshots_timeline_down(3);
                    }
                    return true;
                }
                SplitPaneKind::EmptyStage => return true,
            }
        }
        if tree_inner.is_some_and(|r| r.contains(pos))
            || (self.interaction.focused_pane == FocusedPane::Tree && !self.ui_prefs.sidebar_hidden)
        {
            return self.handle_tree_scroll(is_up);
        }
        false
    }

    fn effective_split_dividers(&self) -> (Option<Rect>, Vec<SplitDividerHit>) {
        if let Some(main_area) = self
            .split
            .split_main_area
            .filter(|_| !self.split.dividers.is_empty())
        {
            return (Some(main_area), self.split.dividers.clone());
        }
        let Some(area) = self.interaction.last_frame_area else {
            return (None, Vec::new());
        };
        if area.width == 0 || area.height == 0 {
            return (None, Vec::new());
        }
        let layout = crate::render::compute_app_layout(self, area, 0, true);
        let main_area = layout.transcript_area;
        if main_area.width == 0 || main_area.height == 0 {
            return (None, Vec::new());
        }
        let dividers = self
            .split
            .compute_split_dividers_with_preview(main_area, self.is_stage_preview_active());
        (Some(main_area), dividers)
    }

    fn handle_active_divider_drag(&mut self, mouse: MouseEvent, pos: Position) -> Option<bool> {
        let drag = self.split.active_divider_drag?;
        let main_area = self
            .split
            .split_main_area
            .filter(|area| area.width > 0 && area.height > 0)
            .unwrap_or(drag.main_area);
        match mouse.kind {
            MouseEventKind::Drag(MouseButton::Left) => {
                let col_ratio = ratio_from_offset(
                    pos.x.saturating_sub(main_area.x),
                    main_area.width,
                    MIN_SPLIT_PANE_WIDTH,
                );
                let row_ratio = ratio_from_offset(
                    pos.y.saturating_sub(main_area.y),
                    main_area.height,
                    MIN_SPLIT_PANE_HEIGHT,
                );
                let effective_layout = self.split.effective_layout(self.is_stage_preview_active());
                match drag.kind {
                    SplitDividerKind::Vertical => {
                        self.split.ratios.col_x = col_ratio;
                    }
                    SplitDividerKind::HorizontalLeft => {
                        self.split.ratios.left_y = if effective_layout == SplitLayout::FourGrid {
                            snap_row_ratio_to_neighbor(
                                row_ratio,
                                self.split.ratios.right_y,
                                main_area.height,
                            )
                        } else {
                            row_ratio
                        };
                    }
                    SplitDividerKind::HorizontalRight => {
                        self.split.ratios.right_y = if effective_layout == SplitLayout::FourGrid {
                            snap_row_ratio_to_neighbor(
                                row_ratio,
                                self.split.ratios.left_y,
                                main_area.height,
                            )
                        } else {
                            row_ratio
                        };
                    }
                    SplitDividerKind::CrossSection => {
                        self.split.ratios.col_x = col_ratio;
                        self.split.ratios.left_y = row_ratio;
                        self.split.ratios.right_y = row_ratio;
                    }
                }
                if let Some(ref mut state) = self.split.active_divider_drag {
                    state.moved = true;
                }
                self.interaction.last_click_info = None;
                Some(true)
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let moved = drag.moved;
                self.split.active_divider_drag = None;
                if moved {
                    self.clear_pane_selection();
                } else {
                    self.interaction.pane_selection = None;
                    self.interaction.frozen_pty_snapshot = None;
                    self.split.selection_slot = None;
                }
                self.maybe_queue_terminal_resize();
                Some(true)
            }
            _ => None,
        }
    }

    fn try_handle_divider_press(&mut self, pos: Position, modifiers: KeyModifiers) -> bool {
        if modifiers != KeyModifiers::NONE {
            return false;
        }
        let (main_area_opt, dividers) = self.effective_split_dividers();
        let (Some(main_area), Some(divider)) =
            (main_area_opt, hit_test_divider(&dividers, pos).copied())
        else {
            return false;
        };
        let now_ms = now_epoch_ms();
        let prev_click_info = self.interaction.last_click_info;
        self.clear_pane_selection();
        let click_count = next_click_count(prev_click_info, pos, now_ms);
        self.interaction.last_click_info = Some((now_ms, pos.x, pos.y, click_count));
        if click_count == 2 {
            match divider.kind {
                SplitDividerKind::Vertical => {
                    self.split.ratios.col_x = DEFAULT_SPLIT_RATIO_PERMILLE;
                }
                SplitDividerKind::HorizontalLeft => {
                    self.split.ratios.left_y = DEFAULT_SPLIT_RATIO_PERMILLE;
                }
                SplitDividerKind::HorizontalRight => {
                    self.split.ratios.right_y = DEFAULT_SPLIT_RATIO_PERMILLE;
                }
                SplitDividerKind::CrossSection => {
                    self.split.ratios.reset();
                }
            }
            self.maybe_queue_terminal_resize();
        } else {
            self.split.active_divider_drag = Some(DividerDragState {
                kind: divider.kind,
                main_area,
                start_ratios: self.split.ratios,
                moved: false,
            });
        }
        true
    }

    pub(super) fn handle_split_mouse_event(&mut self, mouse: MouseEvent) -> bool {
        let pos = Position::new(mouse.column, mouse.row);
        if let Some(handled) = self.handle_active_divider_drag(mouse, pos) {
            return handled;
        }
        let rects = self.effective_pane_rects();
        let hits = self.effective_split_hits();
        let is_dragging = self.interaction.pane_selection.as_ref().is_some_and(|s| s.dragging);

        if is_dragging {
            match mouse.kind {
                MouseEventKind::Drag(MouseButton::Left) => {
                    return self.update_split_drag_selection(&hits, pos);
                }
                MouseEventKind::Up(MouseButton::Left) => {
                    return self.finish_split_drag_selection(&hits, pos, mouse.modifiers);
                }
                _ => {}
            }
        }

        if !is_dragging
            && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Right))
            && !self.has_active_modal()
            && self.has_copyable_selection()
        {
            return self.copy_active_selection();
        }

        if !is_dragging
            && self.interaction.focused_pane == FocusedPane::Terminal
            && self.active_is_terminal()
            && !self.is_terminal_exited(&self.thread_store.active_thread_id)
            && !mouse.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT)
        {
            if let Some(hit) = hits.iter().find(|h| {
                h.kind == SplitPaneKind::Terminal
                    && h.thread_id.as_deref() == Some(self.thread_store.active_thread_id.as_str())
                    && h.content_inner.is_some_and(|r| r.contains(pos))
            }) {
                if let Some(inner) = hit.content_inner {
                    if let Some(handled) = self.try_forward_pty_mouse(inner, mouse) {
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
            return self.handle_split_scroll(pos, rects.tree_inner, &hits, is_up);
        }

        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.split.active_divider_drag = None;
                if let Some(tree_inner) = rects.tree_inner {
                    if tree_inner.contains(pos) {
                        self.handle_tree_left_press(pos, tree_inner);
                        return true;
                    }
                }
                if self.try_handle_divider_press(pos, mouse.modifiers) {
                    return true;
                }
                if self.try_handle_queued_strip_left_press(pos) {
                    return true;
                }
                let Some(hit) = hits.iter().find(|h| h.outer_rect.contains(pos)).cloned() else {
                    self.clear_pane_selection();
                    return false;
                };
                if hit.composer_inner.is_some_and(|r| r.contains(pos)) {
                    self.clear_pane_selection();
                    self.focus_split_slot_from_mouse(&hit);
                    return true;
                }
                if let Some(inner) = hit.content_inner.filter(|r| r.contains(pos)) {
                    if let SplitPaneKind::StageView(stage_id) = hit.kind {
                        self.clear_pane_selection();
                        self.focus_split_slot_from_mouse(&hit);
                        return match stage_id {
                            crate::stage_views::StageViewId::ControlTower => {
                                self.handle_control_tower_press(pos)
                            }
                            crate::stage_views::StageViewId::RaceScorecard => {
                                self.handle_race_scorecard_press(pos)
                            }
                            crate::stage_views::StageViewId::Snapshots => {
                                self.handle_snapshots_timeline_press(pos)
                            }
                        };
                    }
                    if matches!(hit.kind, SplitPaneKind::EmptyStage | SplitPaneKind::Group) {
                        self.clear_pane_selection();
                        self.focus_split_slot_from_mouse(&hit);
                        if hit.kind == SplitPaneKind::EmptyStage {
                            self.focus_tree();
                            self.worktree_panel.sidebar_view = SidebarView::Grein;
                        }
                        return true;
                    }
                    let pane = match hit.kind {
                        SplitPaneKind::Terminal => SelectionPane::Terminal,
                        SplitPaneKind::WorktreeDiff => SelectionPane::WorktreeDiff,
                        SplitPaneKind::SubagentInspector => SelectionPane::SubagentInspector,
                        SplitPaneKind::TraceInspector => SelectionPane::TraceInspector,
                        _ => SelectionPane::Transcript,
                    };
                    let tid = hit
                        .thread_id
                        .clone()
                        .unwrap_or_else(|| self.thread_store.active_thread_id.clone());
                    self.split.selection_slot = Some(hit.slot_id);
                    self.begin_pane_press_selection(super::mouse_selection::PaneSelectionPress {
                        pane,
                        display_thread_id: &tid,
                        pos,
                        inner,
                        scroll_y: hit.scroll_y,
                        lines: &hit.rendered_lines,
                        meta: &hit.rendered_meta,
                    });
                    if mouse.modifiers != KeyModifiers::NONE {
                        self.interaction.last_click_info = None;
                    }
                    return true;
                }
                self.clear_pane_selection();
                self.focus_split_slot_from_mouse(&hit);
                true
            }
            MouseEventKind::Down(MouseButton::Middle) => {
                if let Some(hit) = hits.iter().find(|h| h.outer_rect.contains(pos)).cloned() {
                    self.focus_split_slot_from_mouse(&hit);
                }
                self.paste_primary_or_clipboard()
            }
            _ => false,
        }
    }
}
