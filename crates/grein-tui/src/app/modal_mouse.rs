use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

use crate::render::quick_switcher_modal::{
    agent_picker_geometry, config_picker_geometry, help_modal_popup_area, palette_modal_geometry,
    pin_slot_picker_geometry, profile_picker_geometry, quick_switcher_geometry,
    session_picker_geometry, settings_modal_popup_area, ModalListGeometry,
};
use crate::render::side_question_modal::side_question_popup_area;
use crate::selection::SelectionPane;

use super::mouse_selection::{
    clamp_pos_to_content, resolve_table_cell_cols_for_pane, PaneSelectionPress,
};
use super::types::{ActiveModal, App, OverlayModal as AppOverlayModal};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListModalMouseAction {
    Ignored,
    Consumed,
    Dismiss,
    Select(usize),
    Activate(usize),
}

fn eval_list_modal_mouse(
    mouse: MouseEvent,
    geom: Option<ModalListGeometry>,
    selected_idx: usize,
    item_count: usize,
) -> ListModalMouseAction {
    let pos = Position::new(mouse.column, mouse.row);
    match mouse.kind {
        MouseEventKind::ScrollUp => {
            if item_count == 0 {
                ListModalMouseAction::Consumed
            } else {
                ListModalMouseAction::Select(selected_idx.saturating_sub(1))
            }
        }
        MouseEventKind::ScrollDown => {
            if item_count == 0 {
                ListModalMouseAction::Consumed
            } else {
                ListModalMouseAction::Select((selected_idx + 1).min(item_count - 1))
            }
        }
        MouseEventKind::Down(MouseButton::Left) => {
            let Some(geom) = geom else {
                return ListModalMouseAction::Ignored;
            };
            if !geom.popup_area.contains(pos) {
                return ListModalMouseAction::Dismiss;
            }
            if geom.list_area.contains(pos) {
                let row = geom.scroll_offset + usize::from(pos.y - geom.list_area.y);
                if row < geom.item_count {
                    if row == selected_idx {
                        return ListModalMouseAction::Activate(row);
                    }
                    return ListModalMouseAction::Select(row);
                }
            }
            ListModalMouseAction::Consumed
        }
        _ => ListModalMouseAction::Ignored,
    }
}

impl App {
    fn handle_side_question_modal_mouse(&mut self, mouse: MouseEvent, area: Option<Rect>) -> bool {
        let pos = Position::new(mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.scroll_side_question_modal(-3);
                true
            }
            MouseEventKind::ScrollDown => {
                self.scroll_side_question_modal(3);
                true
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let hit = self.interaction.side_question_modal_hit_map.clone();
                let popup_area = hit
                    .as_ref()
                    .map(|h| h.popup_area)
                    .or_else(|| area.and_then(side_question_popup_area));
                let Some(popup_area) = popup_area else {
                    return false;
                };
                if !popup_area.contains(pos) {
                    self.close_side_question_modal();
                    return true;
                }
                if let Some(hit) = hit {
                    if hit.body_area.width > 0
                        && hit.body_area.height > 0
                        && hit.body_area.contains(pos)
                    {
                        self.begin_pane_press_selection(PaneSelectionPress {
                            pane: SelectionPane::SideQuestion,
                            display_thread_id: "",
                            pos,
                            inner: hit.body_area,
                            scroll_y: hit.scroll_y as usize,
                            lines: &hit.rendered_lines,
                            meta: &hit.rendered_meta,
                        });
                        if mouse.modifiers != KeyModifiers::NONE {
                            self.interaction.last_click_info = None;
                        }
                        return true;
                    }
                }
                if self
                    .interaction
                    .pane_selection
                    .as_ref()
                    .is_some_and(|s| s.pane == SelectionPane::SideQuestion)
                {
                    self.clear_pane_selection();
                }
                true
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let is_sq_dragging = self
                    .interaction
                    .pane_selection
                    .as_ref()
                    .is_some_and(|s| s.pane == SelectionPane::SideQuestion && s.dragging);
                if !is_sq_dragging {
                    return false;
                }
                let Some(hit) = self.interaction.side_question_modal_hit_map.clone() else {
                    self.clear_pane_selection();
                    return true;
                };
                if hit.body_area.width == 0 || hit.body_area.height == 0 {
                    self.clear_pane_selection();
                    return true;
                }
                let focus = clamp_pos_to_content(hit.body_area, hit.scroll_y as usize, pos);
                self.apply_drag_focus_to_selection(focus, pos, &hit.rendered_meta);
                true
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let is_sq_dragging = self
                    .interaction
                    .pane_selection
                    .as_ref()
                    .is_some_and(|s| s.pane == SelectionPane::SideQuestion && s.dragging);
                if !is_sq_dragging {
                    return false;
                }
                let Some(mut sel) = self.interaction.pane_selection.take() else {
                    return true;
                };
                let Some(hit) = self.interaction.side_question_modal_hit_map.clone() else {
                    return true;
                };
                if hit.body_area.width > 0 && hit.body_area.height > 0 {
                    sel.focus = clamp_pos_to_content(hit.body_area, hit.scroll_y as usize, pos);
                }
                sel.dragging = false;
                if sel.press_pos.is_some_and(|p| p != (pos.x, pos.y)) || sel.focus != sel.anchor {
                    sel.drag_moved = true;
                }
                sel.cell_cols = resolve_table_cell_cols_for_pane(
                    sel.pane,
                    &hit.rendered_meta,
                    sel.anchor,
                    sel.focus,
                );
                if !sel.drag_moved && sel.anchor == sel.focus {
                    let click_count = self
                        .interaction
                        .last_click_info
                        .map(|(_, _, _, count)| count);
                    if hit.body_area.width > 0
                        && hit.body_area.height > 0
                        && hit.body_area.contains(pos)
                    {
                        if !self.maybe_queue_link_click(
                            &hit.rendered_meta,
                            sel.anchor,
                            mouse.modifiers,
                            click_count,
                        ) {
                            let _ = self.maybe_copy_code_block_click(
                                &hit.rendered_meta,
                                sel.anchor,
                                mouse.modifiers,
                                click_count,
                            );
                        }
                    }
                    return true;
                }
                self.finalize_drag_selection_text(
                    sel,
                    "",
                    &hit.rendered_lines,
                    &hit.rendered_meta,
                );
                true
            }
            MouseEventKind::Down(MouseButton::Right) => {
                let is_dragging = self
                    .interaction
                    .pane_selection
                    .as_ref()
                    .is_some_and(|s| s.dragging);
                if !is_dragging && self.has_copyable_side_question_selection() {
                    self.copy_active_selection();
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    pub(super) fn handle_active_modal_mouse(&mut self, mouse: MouseEvent) -> Option<bool> {
        let top_modal = self.top_modal()?;
        let area = self.interaction.last_frame_area;
        let pos = Position::new(mouse.column, mouse.row);

        let handled = match top_modal {
            ActiveModal::Permission => match mouse.kind {
                MouseEventKind::ScrollUp => {
                    self.modals.permission_scroll_offset =
                        self.modals.permission_scroll_offset.saturating_sub(3);
                    true
                }
                MouseEventKind::ScrollDown => {
                    self.modals.permission_scroll_offset = self
                        .modals
                        .permission_scroll_offset
                        .saturating_add(3)
                        .min(self.modals.permission_max_scroll);
                    true
                }
                _ => false,
            },
            ActiveModal::ProfileEnterConfirm
            | ActiveModal::WorktreeDelete
            | ActiveModal::ThreadDelete
            | ActiveModal::ActionConfirm
            | ActiveModal::QuitConfirm => false,
            ActiveModal::Settings => {
                if let Some(handled) = self.handle_settings_modal_mouse(mouse) {
                    handled
                } else {
                    match mouse.kind {
                        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                            let is_up = matches!(mouse.kind, MouseEventKind::ScrollUp);
                            self.step_settings_modal_selection(is_up);
                            true
                        }
                        MouseEventKind::Down(MouseButton::Left) => {
                            if let Some(popup_area) = area.and_then(settings_modal_popup_area) {
                                if !popup_area.contains(pos) {
                                    self.close_settings_modal_reverting();
                                }
                                true
                            } else {
                                false
                            }
                        }
                        _ => false,
                    }
                }
            }
            ActiveModal::Help => match mouse.kind {
                MouseEventKind::ScrollUp => {
                    if let Some(help) = self.modals.help_mut() {
                        help.scroll_offset = help.scroll_offset.saturating_sub(3);
                    }
                    true
                }
                MouseEventKind::ScrollDown => {
                    if let Some(help) = self.modals.help_mut() {
                        help.scroll_offset =
                            help.scroll_offset.saturating_add(3).min(help.max_scroll);
                    }
                    true
                }
                MouseEventKind::Down(MouseButton::Left) => {
                    if let Some(popup_area) = area.and_then(|a| help_modal_popup_area(a, self)) {
                        if !popup_area.contains(pos) {
                            self.modals.active = None;
                        }
                        true
                    } else {
                        false
                    }
                }
                _ => false,
            },
            ActiveModal::SideQuestion => self.handle_side_question_modal_mouse(mouse, area),
            ActiveModal::RaceLaunch => match mouse.kind {
                MouseEventKind::ScrollUp => {
                    if let Some(modal) = self.modals.race_launch_mut() {
                        modal.focus_row = modal.focus_row.saturating_sub(1);
                    }
                    true
                }
                MouseEventKind::ScrollDown => {
                    if let Some(modal) = self.modals.race_launch_mut() {
                        modal.focus_row = (modal.focus_row + 1).min(modal.slots.len());
                    }
                    true
                }
                _ => false,
            },
            ActiveModal::PinSlotPicker => {
                let geom = area.and_then(|a| {
                    self.modals
                        .pin_slot_picker()
                        .and_then(|m| pin_slot_picker_geometry(a, m))
                });
                match mouse.kind {
                    MouseEventKind::ScrollUp => {
                        if let Some(modal) = self.modals.pin_slot_picker_mut() {
                            modal.cycle_prev();
                        }
                        true
                    }
                    MouseEventKind::ScrollDown => {
                        if let Some(modal) = self.modals.pin_slot_picker_mut() {
                            modal.cycle_next();
                        }
                        true
                    }
                    MouseEventKind::Down(MouseButton::Left) => {
                        let Some(geom) = geom else {
                            return Some(false);
                        };
                        if !geom.popup_area.contains(pos) {
                            self.modals.active = None;
                            self.interaction.status_notice = Some("Pin cancelled".to_string());
                            return Some(true);
                        }
                        if let Some(card_idx) =
                            geom.card_rects.iter().position(|r| r.contains(pos))
                        {
                            let already_selected = self
                                .modals
                                .pin_slot_picker()
                                .is_some_and(|m| m.selected_index == card_idx);
                            if already_selected {
                                if let Some(AppOverlayModal::PinSlotPicker(modal)) =
                                    self.modals.active.take()
                                {
                                    if let Some(opt) = modal.options.get(card_idx) {
                                        self.apply_pin_slot_option(
                                            &modal.target_thread_id,
                                            &modal.target_title,
                                            opt,
                                        );
                                    }
                                }
                            } else if let Some(modal) = self.modals.pin_slot_picker_mut() {
                                modal.selected_index = card_idx;
                            }
                        }
                        true
                    }
                    _ => false,
                }
            }
            ActiveModal::Palette => {
                let geom = area.and_then(|a| palette_modal_geometry(a, self)).map(|(g, _)| g);
                let entries_len = self
                    .palette_arg_candidates()
                    .map_or_else(|| self.palette_entries().len(), |(_, _, _, c)| c.len());
                let selected_idx = self
                    .modals
                    .palette()
                    .map_or(0, |p| p.match_idx.min(entries_len.saturating_sub(1)));
                match eval_list_modal_mouse(mouse, geom, selected_idx, entries_len) {
                    ListModalMouseAction::Ignored => false,
                    ListModalMouseAction::Consumed => true,
                    ListModalMouseAction::Dismiss => {
                        self.modals.active = None;
                        true
                    }
                    ListModalMouseAction::Select(idx) => {
                        if let Some(p) = self.modals.palette_mut() {
                            p.match_idx = idx;
                        }
                        true
                    }
                    ListModalMouseAction::Activate(idx) => {
                        if let Some(p) = self.modals.palette_mut() {
                            p.match_idx = idx;
                        }
                        self.confirm_palette_selection(true);
                        true
                    }
                }
            }
            ActiveModal::ProfilePicker => {
                let geom = area.and_then(|a| {
                    self.modals
                        .profile_picker()
                        .and_then(|p| profile_picker_geometry(a, p))
                });
                let (selected_idx, count) = self
                    .modals
                    .profile_picker()
                    .map_or((0, 0), |p| (p.selected_idx, p.profiles.len()));
                match eval_list_modal_mouse(mouse, geom, selected_idx, count) {
                    ListModalMouseAction::Ignored => false,
                    ListModalMouseAction::Consumed => true,
                    ListModalMouseAction::Dismiss => {
                        self.modals.active = None;
                        true
                    }
                    ListModalMouseAction::Select(idx) => {
                        if let Some(p) = self.modals.profile_picker_mut() {
                            p.selected_idx = idx;
                        }
                        true
                    }
                    ListModalMouseAction::Activate(idx) => {
                        if let Some(p) = self.modals.profile_picker_mut() {
                            p.selected_idx = idx;
                        }
                        self.confirm_profile_picker_selection();
                        true
                    }
                }
            }
            ActiveModal::AgentPicker => {
                let geom = area.and_then(|a| {
                    self.modals
                        .agent_picker()
                        .and_then(|p| agent_picker_geometry(a, p, self))
                });
                let count = self.ui_prefs.agent_providers.len();
                let selected_idx = self
                    .modals
                    .agent_picker()
                    .map_or(0, |p| p.selected_idx.min(count.saturating_sub(1)));
                match eval_list_modal_mouse(mouse, geom, selected_idx, count) {
                    ListModalMouseAction::Ignored => false,
                    ListModalMouseAction::Consumed => true,
                    ListModalMouseAction::Dismiss => {
                        self.modals.active = None;
                        true
                    }
                    ListModalMouseAction::Select(idx) => {
                        if let Some(p) = self.modals.agent_picker_mut() {
                            p.selected_idx = idx;
                        }
                        true
                    }
                    ListModalMouseAction::Activate(idx) => {
                        if let Some(p) = self.modals.agent_picker_mut() {
                            p.selected_idx = idx;
                        }
                        self.confirm_agent_picker_selection();
                        true
                    }
                }
            }
            ActiveModal::ConfigPicker => {
                let geom_and_scope = area.and_then(|a| {
                    self.modals
                        .config_picker()
                        .and_then(|p| config_picker_geometry(a, p))
                });
                let (geom, scope_rect) = match geom_and_scope {
                    Some((g, s)) => (Some(g), Some(s)),
                    None => (None, None),
                };
                if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
                    && scope_rect.is_some_and(|r| r.contains(pos))
                {
                    if let Some(p) = self.modals.config_picker_mut() {
                        p.set_default = !p.set_default;
                    }
                    return Some(true);
                }
                let (selected_idx, count) = self
                    .modals
                    .config_picker()
                    .map_or((0, 0), |p| (p.selected_index, p.options.len()));
                match eval_list_modal_mouse(mouse, geom, selected_idx, count) {
                    ListModalMouseAction::Ignored => false,
                    ListModalMouseAction::Consumed => true,
                    ListModalMouseAction::Dismiss => {
                        self.modals.active = None;
                        true
                    }
                    ListModalMouseAction::Select(idx) => {
                        if let Some(p) = self.modals.config_picker_mut() {
                            p.selected_index = idx;
                        }
                        true
                    }
                    ListModalMouseAction::Activate(idx) => {
                        if let Some(p) = self.modals.config_picker_mut() {
                            p.selected_index = idx;
                        }
                        self.confirm_config_picker_selection();
                        true
                    }
                }
            }
            ActiveModal::SessionPicker => {
                let geom_and_scope = area.and_then(|a| {
                    self.modals
                        .session_picker()
                        .and_then(|m| session_picker_geometry(a, m))
                });
                let (geom, scope_rect) = match geom_and_scope {
                    Some((g, s)) => (Some(g), Some(s)),
                    None => (None, None),
                };
                if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
                    && scope_rect.is_some_and(|r| r.contains(pos))
                {
                    if let Some(m) = self.modals.session_picker_mut() {
                        m.only_this_dir = !m.only_this_dir;
                        m.selected_idx = 0;
                        m.scroll_offset = 0;
                        m.clamp_selection();
                    }
                    return Some(true);
                }
                let (selected_idx, count) = self.modals.session_picker().map_or((0, 0), |m| {
                    if m.loading || m.error.is_some() || !m.supported {
                        (0, 0)
                    } else {
                        (m.selected_idx, m.filtered_sessions().len())
                    }
                });
                match eval_list_modal_mouse(mouse, geom, selected_idx, count) {
                    ListModalMouseAction::Ignored => false,
                    ListModalMouseAction::Consumed => true,
                    ListModalMouseAction::Dismiss => {
                        self.modals.active = None;
                        true
                    }
                    ListModalMouseAction::Select(idx) => {
                        if let Some(m) = self.modals.session_picker_mut() {
                            m.selected_idx = idx;
                        }
                        true
                    }
                    ListModalMouseAction::Activate(idx) => {
                        if let Some(m) = self.modals.session_picker_mut() {
                            m.selected_idx = idx;
                        }
                        self.confirm_session_picker_selection();
                        true
                    }
                }
            }
            ActiveModal::QuickSwitcher => {
                let geom = area.and_then(|a| {
                    self.modals
                        .quick_switcher()
                        .and_then(|m| quick_switcher_geometry(a, m))
                });
                let (selected_idx, count) = self
                    .modals
                    .quick_switcher()
                    .map_or((0, 0), |m| (m.selected_idx, m.filtered_matches().len()));
                match eval_list_modal_mouse(mouse, geom, selected_idx, count) {
                    ListModalMouseAction::Ignored => false,
                    ListModalMouseAction::Consumed => true,
                    ListModalMouseAction::Dismiss => {
                        self.modals.active = None;
                        true
                    }
                    ListModalMouseAction::Select(idx) => {
                        if let Some(m) = self.modals.quick_switcher_mut() {
                            m.selected_idx = idx;
                        }
                        true
                    }
                    ListModalMouseAction::Activate(idx) => {
                        if let Some(m) = self.modals.quick_switcher_mut() {
                            m.selected_idx = idx;
                        }
                        self.confirm_quick_switcher_selection(false);
                        true
                    }
                }
            }
        };
        let _ = Rect::default();
        Some(handled)
    }
}
