use crossterm::event::{MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::text::Line;

use crate::engine_port::PtyMouseMode;
use crate::markdown::LineMeta;
use crate::selection::{
    resolve_same_table_cell, selection_thread_id, PaneSelection, SelectionPane,
};
use crate::status::now_epoch_ms;

use super::types::{App, AppAction};

const DOUBLE_CLICK_WINDOW_MS: u64 = 400;

pub(super) fn clamp_pos_to_content(inner: Rect, scroll_y: usize, pos: Position) -> (usize, usize) {
    let clamped_col = pos.x.clamp(inner.left(), inner.right().saturating_sub(1));
    let clamped_row = pos.y.clamp(inner.top(), inner.bottom().saturating_sub(1));
    let local_col = usize::from(clamped_col - inner.x);
    let local_row = usize::from(clamped_row - inner.y);
    (scroll_y + local_row, local_col)
}

pub(super) fn resolve_table_cell_cols_for_pane(
    pane: SelectionPane,
    meta: &[LineMeta],
    anchor: (usize, usize),
    focus: (usize, usize),
) -> Option<(usize, usize)> {
    if pane == SelectionPane::Terminal {
        return None;
    }
    resolve_same_table_cell(meta, anchor, focus).map(|(_, cs, ce)| (cs, ce))
}

pub(super) fn next_click_count(
    last_click: Option<(u64, u16, u16, u8)>,
    pos: Position,
    now_ms: u64,
) -> u8 {
    match last_click {
        Some((prev_ms, prev_col, prev_row, prev_count))
            if prev_col == pos.x
                && prev_row == pos.y
                && now_ms >= prev_ms
                && now_ms - prev_ms <= DOUBLE_CLICK_WINDOW_MS =>
        {
            (prev_count % 3) + 1
        }
        _ => 1,
    }
}

impl App {
    pub(super) fn try_forward_pty_mouse(&mut self, inner: Rect, mouse: MouseEvent) -> Option<bool> {
        let snap = self
            .thread_store
            .pty_screens
            .get(&self.thread_store.active_thread_id)?;
        if snap.mouse_protocol_mode == PtyMouseMode::None || snap.scrollback_offset != 0 {
            return None;
        }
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
                thread_id: self.thread_store.active_thread_id.clone(),
                bytes,
            });
            return Some(true);
        }
        if !matches!(
            mouse.kind,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        ) {
            return Some(false);
        }
        None
    }

    pub(super) fn apply_drag_focus_to_selection(
        &mut self,
        focus: (usize, usize),
        pos: Position,
        meta: &[LineMeta],
    ) {
        let Some(pane) = self.interaction.pane_selection.as_ref().map(|s| s.pane) else {
            return;
        };
        let cell_cols = self
            .interaction
            .pane_selection
            .as_ref()
            .and_then(|sel| resolve_table_cell_cols_for_pane(pane, meta, sel.anchor, focus));
        if let Some(ref mut sel) = self.interaction.pane_selection {
            if sel.press_pos.is_some_and(|p| p != (pos.x, pos.y)) || focus != sel.anchor {
                sel.drag_moved = true;
            }
            sel.focus = focus;
            sel.cell_cols = cell_cols;
        }
    }

    pub(super) fn finalize_drag_selection_text(
        &mut self,
        mut sel: PaneSelection,
        display_thread_id: &str,
        lines: &[Line<'static>],
        meta: &[LineMeta],
    ) {
        self.interaction.last_click_info = None;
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
}

pub(super) struct PaneSelectionPress<'a> {
    pub pane: SelectionPane,
    pub display_thread_id: &'a str,
    pub pos: Position,
    pub inner: Rect,
    pub scroll_y: usize,
    pub lines: &'a [Line<'static>],
    pub meta: &'a [LineMeta],
}

impl App {
    pub(super) fn begin_pane_press_selection(&mut self, press: PaneSelectionPress<'_>) {
        let PaneSelectionPress {
            pane,
            display_thread_id,
            pos,
            inner,
            scroll_y,
            lines,
            meta,
        } = press;
        let local_col = usize::from(pos.x - inner.x);
        let local_row = usize::from(pos.y - inner.y);
        let content_row = if pane == SelectionPane::Terminal {
            local_row
        } else {
            scroll_y + local_row
        };
        let now_ms = now_epoch_ms();
        let click_count = next_click_count(self.interaction.last_click_info, pos, now_ms);
        self.interaction.last_click_info = Some((now_ms, pos.x, pos.y, click_count));

        if pane == SelectionPane::Terminal {
            self.interaction.frozen_pty_snapshot = self
                .thread_store
                .pty_screens
                .get(display_thread_id)
                .cloned()
                .map(|s| (display_thread_id.to_string(), s));
        } else {
            self.interaction.frozen_pty_snapshot = None;
        }

        match click_count {
            2 => self.select_word_in_content(
                pane,
                display_thread_id,
                content_row,
                local_col,
                lines,
                meta,
            ),
            3 => self.select_line_in_content(
                pane,
                display_thread_id,
                content_row,
                local_col,
                lines,
                meta,
            ),
            _ => {
                self.interaction.pane_selection = Some(PaneSelection {
                    pane,
                    thread_id: selection_thread_id(pane, display_thread_id),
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
    }
}
