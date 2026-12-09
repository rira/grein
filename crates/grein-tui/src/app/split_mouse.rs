use std::sync::Arc;

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::text::Line;

use crate::engine_port::PtyMouseMode;
use crate::markdown::LineMeta;
use crate::runner::now_epoch_ms;
use crate::selection::{selection_thread_id, PaneSelection, SelectionPane};
use crate::split::{SplitPaneHit, SplitPaneKind};

use super::types::{App, AppAction, FocusedPane, SidebarView};

const DOUBLE_CLICK_WINDOW_MS: u64 = 400;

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
                .frozen_pty_snapshot
                .as_ref()
                .filter(|(tid, _)| tid == display_thread_id)
                .map(|(_, s)| s)
                .or_else(|| self.pty_screens.get(display_thread_id))
                .and_then(|snap| {
                    let row = snap.cells.get(content_row)?;
                    let is_wrapped = snap.row_wrapped.get(content_row).copied().unwrap_or(false);
                    let text = Self::pty_row_text_for_word_bounds(row, is_wrapped);
                    crate::selection::word_bounds_at(&text, local_col)
                        .map(|(ws, we)| ((content_row, ws), (content_row, we), None))
                }),
            SelectionPane::Transcript | SelectionPane::WorktreeDiff => {
                crate::selection::resolve_double_click_selection(lines, meta, content_row, local_col)
            }
        };

        let Some((start, end, cell_cols)) = resolved else {
            self.pane_selection = None;
            self.frozen_pty_snapshot = None;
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
        self.frozen_pty_snapshot = None;
        if text.is_empty() {
            self.pane_selection = None;
            self.split.selection_slot = None;
        } else {
            sel.selected_text = Some(text);
            self.pane_selection = Some(sel);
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
                self.frozen_pty_snapshot = None;
                if text.is_empty() {
                    self.pane_selection = None;
                    self.split.selection_slot = None;
                } else {
                    sel.selected_text = Some(text);
                    self.pane_selection = Some(sel);
                }
                return;
            }
        }

        let end_col = match pane {
            SelectionPane::Terminal => self
                .frozen_pty_snapshot
                .as_ref()
                .filter(|(tid, _)| tid == display_thread_id)
                .map(|(_, s)| s)
                .or_else(|| self.pty_screens.get(display_thread_id))
                .and_then(|snap| {
                    let row = snap.cells.get(content_row)?;
                    let is_wrapped = snap.row_wrapped.get(content_row).copied().unwrap_or(false);
                    let len = Self::pty_row_effective_len(row, is_wrapped);
                    (len > 0).then_some(len - 1)
                }),
            SelectionPane::Transcript | SelectionPane::WorktreeDiff => {
                lines.get(content_row).and_then(|line| {
                    let is_hard_ended = !meta.get(content_row + 1).is_some_and(|m| m.soft_wrapped);
                    Self::line_trimmed_end_col(line, is_hard_ended)
                })
            }
        };

        let Some(line_end) = end_col else {
            self.pane_selection = None;
            self.frozen_pty_snapshot = None;
            self.split.selection_slot = None;
            return;
        };

        let mut sel = PaneSelection {
            pane,
            thread_id: selection_thread_id(pane, display_thread_id),
            anchor: (content_row, 0),
            focus: (content_row, line_end),
            dragging: false,
            drag_moved: false,
            press_pos: None,
            cell_cols: None,
            selected_text: None,
        };
        let text = self.extract_selection_text_with_lines(&sel, display_thread_id, lines, meta);
        self.frozen_pty_snapshot = None;
        if text.is_empty() {
            self.pane_selection = None;
            self.split.selection_slot = None;
        } else {
            sel.selected_text = Some(text);
            self.pane_selection = Some(sel);
        }
    }

    fn effective_split_hits(&self) -> Vec<SplitPaneHit> {
        if !self.split.rendered_panes.is_empty() {
            return self.split.rendered_panes.clone();
        }
        let Some(area) = self.last_frame_area else {
            return Vec::new();
        };
        if area.width == 0 || area.height == 0 {
            return Vec::new();
        }
        let layout = crate::render::compute_app_layout(self, area, 0, true);
        let slots = self.split.compute_split_rects(layout.transcript_area);
        slots
            .into_iter()
            .map(|slot| {
                let tid = slot.thread_id.clone();
                let kind = match tid.as_deref() {
                    None => SplitPaneKind::EmptyStage,
                    Some(id) if self.is_group_thread(id) => SplitPaneKind::Group,
                    Some(id) if self.is_terminal_thread(id) => SplitPaneKind::Terminal,
                    Some(_) => SplitPaneKind::Agent,
                };
                let inner_w = slot.rect.width.saturating_sub(2);
                let inner_h = slot.rect.height.saturating_sub(2);
                let content_inner = (inner_w > 0 && inner_h > 0).then(|| {
                    Rect::new(slot.rect.x + 1, slot.rect.y + 1, inner_w, inner_h)
                });
                let scroll_y = tid
                    .as_deref()
                    .map(|id| self.transcript_viewport(id).scroll_offset())
                    .unwrap_or(0);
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
        self.split.focus_slot(hit.slot_id);
        let Some(ref tid) = hit.thread_id else {
            return;
        };
        if hit.is_preview {
            return;
        }
        if tid != &self.active_thread_id {
            let _ = self.request_activate_thread(tid, true);
        } else if self.is_group_thread(tid) {
            self.focus_tree();
        } else if self.is_terminal_thread(tid) {
            self.set_focus(FocusedPane::Terminal);
        } else {
            self.set_focus(FocusedPane::Composer);
        }
    }

    fn clamp_to_hit_content(hit: &SplitPaneHit, inner: Rect, pos: Position) -> (usize, usize) {
        let clamped_col = pos.x.clamp(inner.left(), inner.right().saturating_sub(1));
        let clamped_row = pos.y.clamp(inner.top(), inner.bottom().saturating_sub(1));
        let local_col = usize::from(clamped_col - inner.x);
        let local_row = usize::from(clamped_row - inner.y);
        let scroll_y = match hit.kind {
            SplitPaneKind::Terminal => 0,
            _ => hit.scroll_y,
        };
        (scroll_y + local_row, local_col)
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
        let Some(pane) = self.pane_selection.as_ref().map(|s| s.pane) else {
            return false;
        };
        let focus = Self::clamp_to_hit_content(hit, inner, pos);
        let cell_cols = if pane != SelectionPane::Terminal {
            self.pane_selection.as_ref().and_then(|sel| {
                crate::selection::resolve_same_table_cell(&hit.rendered_meta, sel.anchor, focus)
                    .map(|(_, cs, ce)| (cs, ce))
            })
        } else {
            None
        };
        if let Some(ref mut sel) = self.pane_selection {
            if sel.press_pos.is_some_and(|p| p != (pos.x, pos.y)) || focus != sel.anchor {
                sel.drag_moved = true;
            }
            sel.focus = focus;
            sel.cell_cols = cell_cols;
        }
        true
    }

    fn finish_split_drag_selection(&mut self, hits: &[SplitPaneHit], pos: Position) -> bool {
        let Some(mut sel) = self.pane_selection.take() else {
            self.frozen_pty_snapshot = None;
            self.split.selection_slot = None;
            return false;
        };
        let hit_opt = self
            .split
            .selection_slot
            .and_then(|sid| hits.iter().find(|h| h.slot_id == sid));
        let Some(hit) = hit_opt.cloned() else {
            self.frozen_pty_snapshot = None;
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
        sel.cell_cols = if sel.pane != SelectionPane::Terminal {
            crate::selection::resolve_same_table_cell(&hit.rendered_meta, sel.anchor, sel.focus)
                .map(|(_, cs, ce)| (cs, ce))
        } else {
            None
        };
        let click_count = self.last_click_info.map(|(_, _, _, count)| count);
        if !sel.drag_moved {
            self.frozen_pty_snapshot = None;
            self.split.selection_slot = None;
            if click_count == Some(1) && hit.content_inner.is_some_and(|r| r.contains(pos)) {
                let saved_click_info = self.last_click_info;
                self.focus_split_slot_from_mouse(&hit);
                if !self.has_active_modal() {
                    self.last_click_info = saved_click_info;
                }
            }
            return true;
        }
        self.last_click_info = None;
        let tid = hit
            .thread_id
            .as_deref()
            .unwrap_or(&self.active_thread_id);
        let text = self.extract_selection_text_with_lines(
            &sel,
            tid,
            &hit.rendered_lines,
            &hit.rendered_meta,
        );
        self.frozen_pty_snapshot = None;
        if text.is_empty() {
            self.pane_selection = None;
            self.split.selection_slot = None;
        } else {
            sel.selected_text = Some(text);
            self.pane_selection = Some(sel);
        }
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
                SplitPaneKind::Agent => {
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
                        self.worktree_diff_scroll = self.worktree_diff_scroll.saturating_sub(3);
                    } else {
                        self.worktree_diff_scroll = self
                            .worktree_diff_scroll
                            .saturating_add(3)
                            .min(self.worktree_diff_max_scroll);
                    }
                    return true;
                }
                SplitPaneKind::Group | SplitPaneKind::EmptyStage => return true,
            }
        }
        if tree_inner.is_some_and(|r| r.contains(pos))
            || (self.focused_pane == FocusedPane::Tree && !self.sidebar_hidden)
        {
            return self.handle_tree_scroll(is_up);
        }
        false
    }

    pub(super) fn handle_split_mouse_event(&mut self, mouse: MouseEvent) -> bool {
        let rects = self.effective_pane_rects();
        let pos = Position::new(mouse.column, mouse.row);
        let hits = self.effective_split_hits();
        let is_dragging = self.pane_selection.as_ref().is_some_and(|s| s.dragging);

        if is_dragging {
            match mouse.kind {
                MouseEventKind::Drag(MouseButton::Left) => {
                    return self.update_split_drag_selection(&hits, pos);
                }
                MouseEventKind::Up(MouseButton::Left) => {
                    return self.finish_split_drag_selection(&hits, pos);
                }
                _ => {}
            }
        }

        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Right))
            && !self.has_active_modal()
            && self.has_copyable_selection()
        {
            return self.copy_active_selection();
        }

        if !is_dragging
            && self.focused_pane == FocusedPane::Terminal
            && self.active_is_terminal()
            && !self.is_terminal_exited(&self.active_thread_id)
            && !mouse.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT)
        {
            if let Some(hit) = hits.iter().find(|h| {
                h.kind == SplitPaneKind::Terminal
                    && h.thread_id.as_deref() == Some(self.active_thread_id.as_str())
                    && h.content_inner.is_some_and(|r| r.contains(pos))
            }) {
                if let (Some(inner), Some(snap)) = (
                    hit.content_inner,
                    self.pty_screens.get(&self.active_thread_id),
                ) {
                    if snap.mouse_protocol_mode != PtyMouseMode::None && snap.scrollback_offset == 0
                    {
                        let local_col = mouse.column - inner.x;
                        let local_row = mouse.row - inner.y;
                        if let Some(bytes) = crate::vt_input::encode_mouse_event(
                            mouse,
                            local_col,
                            local_row,
                            snap.mouse_protocol_mode,
                            snap.mouse_protocol_encoding,
                        ) {
                            self.pending_actions.push_back(AppAction::PtyWrite {
                                thread_id: self.active_thread_id.clone(),
                                bytes,
                            });
                            return true;
                        }
                        if !matches!(
                            mouse.kind,
                            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                        ) {
                            return false;
                        }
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
                if let Some(tree_inner) = rects.tree_inner {
                    if tree_inner.contains(pos) {
                        self.handle_tree_left_press(pos, tree_inner);
                        return true;
                    }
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
                    if matches!(hit.kind, SplitPaneKind::EmptyStage | SplitPaneKind::Group) {
                        self.clear_pane_selection();
                        self.focus_split_slot_from_mouse(&hit);
                        if hit.kind == SplitPaneKind::EmptyStage {
                            self.focus_tree();
                            self.sidebar_view = SidebarView::Grein;
                        }
                        return true;
                    }
                    let prev_click_info = self.last_click_info;
                    let pane = match hit.kind {
                        SplitPaneKind::Terminal => SelectionPane::Terminal,
                        SplitPaneKind::WorktreeDiff => SelectionPane::WorktreeDiff,
                        _ => SelectionPane::Transcript,
                    };
                    let tid = hit
                        .thread_id
                        .clone()
                        .unwrap_or_else(|| self.active_thread_id.clone());
                    let local_col = usize::from(pos.x - inner.x);
                    let local_row = usize::from(pos.y - inner.y);
                    let content_row = if pane == SelectionPane::Terminal {
                        local_row
                    } else {
                        hit.scroll_y + local_row
                    };
                    let now_ms = now_epoch_ms();
                    let click_count = match prev_click_info {
                        Some((prev_ms, prev_col, prev_row, prev_count))
                            if prev_col == pos.x
                                && prev_row == pos.y
                                && now_ms >= prev_ms
                                && now_ms - prev_ms <= DOUBLE_CLICK_WINDOW_MS =>
                        {
                            (prev_count % 3) + 1
                        }
                        _ => 1,
                    };
                    self.last_click_info = Some((now_ms, pos.x, pos.y, click_count));
                    if pane == SelectionPane::Terminal {
                        self.frozen_pty_snapshot = self
                            .pty_screens
                            .get(&tid)
                            .cloned()
                            .map(|s| (tid.clone(), s));
                    } else {
                        self.frozen_pty_snapshot = None;
                    }
                    self.split.selection_slot = Some(hit.slot_id);
                    match click_count {
                        2 => self.select_word_in_content(
                            pane,
                            &tid,
                            content_row,
                            local_col,
                            &hit.rendered_lines,
                            &hit.rendered_meta,
                        ),
                        3 => self.select_line_in_content(
                            pane,
                            &tid,
                            content_row,
                            local_col,
                            &hit.rendered_lines,
                            &hit.rendered_meta,
                        ),
                        _ => {
                            self.pane_selection = Some(PaneSelection {
                                pane,
                                thread_id: selection_thread_id(pane, &tid),
                                anchor: (content_row, local_col),
                                focus: (content_row, local_col),
                                dragging: true,
                                drag_moved: false,
                                press_pos: Some((pos.x, pos.y)),
                                cell_cols: None,
                                selected_text: None,
                            });
                        }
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
