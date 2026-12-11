use std::collections::{HashMap, VecDeque};

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

use crate::engine_port::AgentConfigChoice;
use crate::render::quick_switcher_modal::{
    agent_picker_geometry, config_picker_geometry, help_modal_popup_area, palette_modal_geometry,
    pin_slot_picker_geometry, profile_picker_geometry, quick_switcher_geometry,
    session_picker_geometry, settings_modal_popup_area, ModalListGeometry,
};
use crate::split::PinSlotPickerModal;
use crate::theme::ThemePickerModal;
use crate::ui::SingleLineInput;

use super::permissions::{PendingPermission, PermissionUiMeta};
use super::profiles::{PendingProfileEnterConfirm, ProfilePickerModal};
use super::quick_switcher::QuickSwitcherModal;
use super::session_picker::SessionPickerModal;
use super::types::{App, OverlayModal as AppOverlayModal};
use super::worktree_panel::PendingWorktreeDelete;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActiveModal {
    Permission,
    ProfileEnterConfirm,
    WorktreeDelete,
    ThreadDelete,
    ActionConfirm,
    QuitConfirm,
    Palette,
    Settings,
    AgentPicker,
    ProfilePicker,
    ConfigPicker,
    SessionPicker,
    QuickSwitcher,
    PinSlotPicker,
    Help,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingThreadDelete {
    pub thread_id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingActionKind {
    ClearSession {
        thread_id: String,
        turn_count: usize,
    },
    PruneWorktrees {
        worktree_count: usize,
        dirty_count: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingActionConfirm {
    pub kind: PendingActionKind,
    pub title: String,
    pub summary: String,
    pub confirm_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingQuitConfirm {
    pub active_terminals: usize,
    pub busy_agents: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPickerModal {
    pub thread_id: String,
    pub config_id: String,
    pub title: String,
    pub current_value: String,
    pub options: Vec<AgentConfigChoice>,
    pub selected_index: usize,
    pub set_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentPickerModal {
    pub selected_idx: usize,
    pub target_thread_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaletteModalState {
    pub input: SingleLineInput,
    pub match_idx: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HelpModalState {
    pub scroll_offset: u16,
    pub max_scroll: u16,
    pub filter_active: bool,
    pub filter_input: SingleLineInput,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UrgentModal {
    Permission(PendingPermission),
    ProfileEnterConfirm(PendingProfileEnterConfirm),
    WorktreeDelete(PendingWorktreeDelete),
    ThreadDelete(PendingThreadDelete),
    ActionConfirm(PendingActionConfirm),
    QuitConfirm(PendingQuitConfirm),
}

impl UrgentModal {
    pub fn active_modal(&self) -> ActiveModal {
        match self {
            Self::Permission(_) => ActiveModal::Permission,
            Self::ProfileEnterConfirm(_) => ActiveModal::ProfileEnterConfirm,
            Self::WorktreeDelete(_) => ActiveModal::WorktreeDelete,
            Self::ThreadDelete(_) => ActiveModal::ThreadDelete,
            Self::ActionConfirm(_) => ActiveModal::ActionConfirm,
            Self::QuitConfirm(_) => ActiveModal::QuitConfirm,
        }
    }

    fn priority_rank(&self) -> u8 {
        match self {
            Self::Permission(_) => 0,
            Self::ProfileEnterConfirm(_) => 1,
            Self::WorktreeDelete(_) => 2,
            Self::ThreadDelete(_) => 3,
            Self::ActionConfirm(_) => 4,
            Self::QuitConfirm(_) => 5,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayModal {
    Palette(PaletteModalState),
    Settings(ThemePickerModal),
    AgentPicker(AgentPickerModal),
    ProfilePicker(ProfilePickerModal),
    ConfigPicker(ConfigPickerModal),
    SessionPicker(SessionPickerModal),
    QuickSwitcher(QuickSwitcherModal),
    PinSlotPicker(PinSlotPickerModal),
    Help(HelpModalState),
}

impl OverlayModal {
    pub fn active_modal(&self) -> ActiveModal {
        match self {
            Self::Palette(_) => ActiveModal::Palette,
            Self::Settings(_) => ActiveModal::Settings,
            Self::AgentPicker(_) => ActiveModal::AgentPicker,
            Self::ProfilePicker(_) => ActiveModal::ProfilePicker,
            Self::ConfigPicker(_) => ActiveModal::ConfigPicker,
            Self::SessionPicker(_) => ActiveModal::SessionPicker,
            Self::QuickSwitcher(_) => ActiveModal::QuickSwitcher,
            Self::PinSlotPicker(_) => ActiveModal::PinSlotPicker,
            Self::Help(_) => ActiveModal::Help,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModalHost {
    pub urgent_queue: VecDeque<UrgentModal>,
    pub deferred_permissions: VecDeque<PendingPermission>,
    pub permission_meta: HashMap<String, PermissionUiMeta>,
    pub permission_scroll_offset: u16,
    pub permission_max_scroll: u16,
    pub active: Option<OverlayModal>,
}

impl ModalHost {
    pub fn top_modal(&self) -> Option<ActiveModal> {
        if let Some(urgent) = self.urgent_queue.front() {
            Some(urgent.active_modal())
        } else {
            self.active.as_ref().map(OverlayModal::active_modal)
        }
    }

    pub fn has_active_modal(&self) -> bool {
        !self.urgent_queue.is_empty() || self.active.is_some()
    }

    pub fn prepare_for_overlay(&mut self) {
        self.active = None;
    }

    pub fn push_permission(&mut self, perm: PendingPermission) {
        self.push_permission_with_meta(perm, PermissionUiMeta::default());
    }

    pub fn push_permission_with_meta(
        &mut self,
        mut perm: PendingPermission,
        mut meta: PermissionUiMeta,
    ) {
        if perm.options.is_empty() {
            perm.selected_idx = 0;
        } else {
            perm.selected_idx = perm.selected_idx.min(perm.options.len() - 1);
        }
        if self.has_permission_id(&perm.request_id) {
            return;
        }
        let insert_idx = self
            .urgent_queue
            .iter()
            .position(|u| u.priority_rank() > 0)
            .unwrap_or(self.urgent_queue.len());
        meta.deferred = false;
        meta.manually_deferred = false;
        if insert_idx == 0 {
            self.permission_scroll_offset = 0;
            self.permission_max_scroll = 0;
            meta.shown_at.get_or_insert_with(std::time::Instant::now);
        }
        self.permission_meta.insert(perm.request_id.clone(), meta);
        self.urgent_queue
            .insert(insert_idx, UrgentModal::Permission(perm));
    }

    pub fn has_permission_id(&self, request_id: &str) -> bool {
        self.urgent_queue
            .iter()
            .any(|u| matches!(u, UrgentModal::Permission(p) if p.request_id == request_id))
            || self
                .deferred_permissions
                .iter()
                .any(|p| p.request_id == request_id)
    }

    pub fn permission_meta(&self, request_id: &str) -> Option<&PermissionUiMeta> {
        self.permission_meta.get(request_id)
    }

    pub fn deferred_permission_count(&self) -> usize {
        self.deferred_permissions.len()
    }

    pub fn stamp_front_permission_shown(&mut self) {
        let Some(UrgentModal::Permission(front)) = self.urgent_queue.front() else {
            return;
        };
        let meta = self.permission_meta.entry(front.request_id.clone()).or_default();
        meta.deferred = false;
        meta.shown_at.get_or_insert_with(std::time::Instant::now);
    }

    pub fn active_permission(&self) -> Option<&PendingPermission> {
        match self.urgent_queue.front() {
            Some(UrgentModal::Permission(p)) => Some(p),
            _ => None,
        }
    }

    pub fn active_permission_mut(&mut self) -> Option<&mut PendingPermission> {
        match self.urgent_queue.front_mut() {
            Some(UrgentModal::Permission(p)) => Some(p),
            _ => None,
        }
    }

    pub fn take_active_permission(&mut self) -> Option<PendingPermission> {
        if matches!(self.urgent_queue.front(), Some(UrgentModal::Permission(_))) {
            self.permission_scroll_offset = 0;
            self.permission_max_scroll = 0;
            if let Some(UrgentModal::Permission(p)) = self.urgent_queue.pop_front() {
                self.permission_meta.remove(&p.request_id);
                self.stamp_front_permission_shown();
                return Some(p);
            }
        }
        None
    }

    pub fn has_permission_for_thread(&self, thread_id: &str) -> bool {
        self.urgent_queue.iter().any(|u| {
            matches!(u, UrgentModal::Permission(p) if p.thread_id.as_deref() == Some(thread_id))
        }) || self
            .deferred_permissions
            .iter()
            .any(|p| p.thread_id.as_deref() == Some(thread_id))
    }

    pub fn clear_all_permissions_and_modals(&mut self) {
        self.urgent_queue.clear();
        self.deferred_permissions.clear();
        self.permission_meta.clear();
        self.permission_scroll_offset = 0;
        self.permission_max_scroll = 0;
        self.active = None;
    }

    pub fn pending_permission_count(&self) -> usize {
        self.urgent_queue
            .iter()
            .filter(|u| matches!(u, UrgentModal::Permission(_)))
            .count()
    }

    fn set_urgent_singleton(&mut self, item: UrgentModal) {
        let rank = item.priority_rank();
        self.urgent_queue.retain(|u| u.priority_rank() != rank);
        let insert_idx = self
            .urgent_queue
            .iter()
            .position(|u| u.priority_rank() > rank)
            .unwrap_or(self.urgent_queue.len());
        self.urgent_queue.insert(insert_idx, item);
    }

    fn clear_urgent_rank(&mut self, rank: u8) {
        self.urgent_queue.retain(|u| u.priority_rank() != rank);
    }

    pub fn set_profile_enter(&mut self, confirm: PendingProfileEnterConfirm) {
        self.set_urgent_singleton(UrgentModal::ProfileEnterConfirm(confirm));
    }

    pub fn clear_profile_enter(&mut self) {
        self.clear_urgent_rank(1);
    }

    pub fn profile_enter(&self) -> Option<&PendingProfileEnterConfirm> {
        self.urgent_queue.iter().find_map(|u| match u {
            UrgentModal::ProfileEnterConfirm(p) => Some(p),
            _ => None,
        })
    }

    pub fn set_worktree_delete(&mut self, pending: PendingWorktreeDelete) {
        self.set_urgent_singleton(UrgentModal::WorktreeDelete(pending));
    }

    pub fn clear_worktree_delete(&mut self) {
        self.clear_urgent_rank(2);
    }

    pub fn worktree_delete(&self) -> Option<&PendingWorktreeDelete> {
        self.urgent_queue.iter().find_map(|u| match u {
            UrgentModal::WorktreeDelete(w) => Some(w),
            _ => None,
        })
    }

    pub fn set_thread_delete(&mut self, pending: PendingThreadDelete) {
        self.set_urgent_singleton(UrgentModal::ThreadDelete(pending));
    }

    pub fn clear_thread_delete(&mut self) {
        self.clear_urgent_rank(3);
    }

    pub fn thread_delete(&self) -> Option<&PendingThreadDelete> {
        self.urgent_queue.iter().find_map(|u| match u {
            UrgentModal::ThreadDelete(t) => Some(t),
            _ => None,
        })
    }

    pub fn set_action_confirm(&mut self, pending: PendingActionConfirm) {
        self.set_urgent_singleton(UrgentModal::ActionConfirm(pending));
    }

    pub fn clear_action_confirm(&mut self) {
        self.clear_urgent_rank(4);
    }

    pub fn action_confirm(&self) -> Option<&PendingActionConfirm> {
        self.urgent_queue.iter().find_map(|u| match u {
            UrgentModal::ActionConfirm(a) => Some(a),
            _ => None,
        })
    }

    pub fn set_quit_confirm(&mut self, pending: PendingQuitConfirm) {
        self.set_urgent_singleton(UrgentModal::QuitConfirm(pending));
    }

    pub fn clear_quit_confirm(&mut self) {
        self.clear_urgent_rank(5);
    }

    pub fn quit_confirm(&self) -> Option<&PendingQuitConfirm> {
        self.urgent_queue.iter().find_map(|u| match u {
            UrgentModal::QuitConfirm(q) => Some(q),
            _ => None,
        })
    }

    pub fn is_palette_active(&self) -> bool {
        matches!(self.active, Some(OverlayModal::Palette(_)))
    }

    pub fn palette(&self) -> Option<&PaletteModalState> {
        match self.active.as_ref() {
            Some(OverlayModal::Palette(p)) => Some(p),
            _ => None,
        }
    }

    pub fn palette_mut(&mut self) -> Option<&mut PaletteModalState> {
        match self.active.as_mut() {
            Some(OverlayModal::Palette(p)) => Some(p),
            _ => None,
        }
    }

    pub fn settings(&self) -> Option<&ThemePickerModal> {
        match self.active.as_ref() {
            Some(OverlayModal::Settings(s)) => Some(s),
            _ => None,
        }
    }

    pub fn settings_mut(&mut self) -> Option<&mut ThemePickerModal> {
        match self.active.as_mut() {
            Some(OverlayModal::Settings(s)) => Some(s),
            _ => None,
        }
    }

    pub fn agent_picker(&self) -> Option<&AgentPickerModal> {
        match self.active.as_ref() {
            Some(OverlayModal::AgentPicker(a)) => Some(a),
            _ => None,
        }
    }

    pub fn agent_picker_mut(&mut self) -> Option<&mut AgentPickerModal> {
        match self.active.as_mut() {
            Some(OverlayModal::AgentPicker(a)) => Some(a),
            _ => None,
        }
    }

    pub fn profile_picker(&self) -> Option<&ProfilePickerModal> {
        match self.active.as_ref() {
            Some(OverlayModal::ProfilePicker(p)) => Some(p),
            _ => None,
        }
    }

    pub fn profile_picker_mut(&mut self) -> Option<&mut ProfilePickerModal> {
        match self.active.as_mut() {
            Some(OverlayModal::ProfilePicker(p)) => Some(p),
            _ => None,
        }
    }

    pub fn config_picker(&self) -> Option<&ConfigPickerModal> {
        match self.active.as_ref() {
            Some(OverlayModal::ConfigPicker(c)) => Some(c),
            _ => None,
        }
    }

    pub fn config_picker_mut(&mut self) -> Option<&mut ConfigPickerModal> {
        match self.active.as_mut() {
            Some(OverlayModal::ConfigPicker(c)) => Some(c),
            _ => None,
        }
    }

    pub fn session_picker(&self) -> Option<&SessionPickerModal> {
        match self.active.as_ref() {
            Some(OverlayModal::SessionPicker(s)) => Some(s),
            _ => None,
        }
    }

    pub fn session_picker_mut(&mut self) -> Option<&mut SessionPickerModal> {
        match self.active.as_mut() {
            Some(OverlayModal::SessionPicker(s)) => Some(s),
            _ => None,
        }
    }

    pub fn quick_switcher(&self) -> Option<&QuickSwitcherModal> {
        match self.active.as_ref() {
            Some(OverlayModal::QuickSwitcher(q)) => Some(q),
            _ => None,
        }
    }

    pub fn quick_switcher_mut(&mut self) -> Option<&mut QuickSwitcherModal> {
        match self.active.as_mut() {
            Some(OverlayModal::QuickSwitcher(q)) => Some(q),
            _ => None,
        }
    }

    pub fn pin_slot_picker(&self) -> Option<&PinSlotPickerModal> {
        match self.active.as_ref() {
            Some(OverlayModal::PinSlotPicker(p)) => Some(p),
            _ => None,
        }
    }

    pub fn pin_slot_picker_mut(&mut self) -> Option<&mut PinSlotPickerModal> {
        match self.active.as_mut() {
            Some(OverlayModal::PinSlotPicker(p)) => Some(p),
            _ => None,
        }
    }

    pub fn is_help_active(&self) -> bool {
        matches!(self.active, Some(OverlayModal::Help(_)))
    }

    pub fn help(&self) -> Option<&HelpModalState> {
        match self.active.as_ref() {
            Some(OverlayModal::Help(h)) => Some(h),
            _ => None,
        }
    }

    pub fn help_mut(&mut self) -> Option<&mut HelpModalState> {
        match self.active.as_mut() {
            Some(OverlayModal::Help(h)) => Some(h),
            _ => None,
        }
    }

    pub fn clear_for_deleted_thread(&mut self, thread_id: &str) {
        let mut removed_perm_ids = Vec::new();
        self.urgent_queue.retain(|u| match u {
            UrgentModal::Permission(p) if p.thread_id.as_deref() == Some(thread_id) => {
                removed_perm_ids.push(p.request_id.clone());
                false
            }
            UrgentModal::ProfileEnterConfirm(p) => p.target_thread_id != thread_id,
            UrgentModal::ThreadDelete(p) => p.thread_id != thread_id,
            UrgentModal::ActionConfirm(a) => !matches!(
                &a.kind,
                PendingActionKind::ClearSession { thread_id: tid, .. } if tid == thread_id
            ),
            _ => true,
        });
        self.deferred_permissions.retain(|p| {
            if p.thread_id.as_deref() == Some(thread_id) {
                removed_perm_ids.push(p.request_id.clone());
                false
            } else {
                true
            }
        });
        for id in removed_perm_ids {
            self.permission_meta.remove(&id);
        }
        self.stamp_front_permission_shown();
        if let Some(OverlayModal::QuickSwitcher(qs)) = self.active.as_mut() {
            qs.items.retain(|item| item.thread_id != thread_id);
            qs.clamp_selection();
        }
        let clear_overlay = match self.active.as_ref() {
            Some(OverlayModal::ConfigPicker(p)) => p.thread_id == thread_id,
            Some(OverlayModal::AgentPicker(p)) => p.target_thread_id == thread_id,
            Some(OverlayModal::SessionPicker(p)) => p.thread_id == thread_id,
            Some(OverlayModal::PinSlotPicker(p)) => p.target_thread_id == thread_id,
            _ => false,
        };
        if clear_overlay {
            self.active = None;
        }
    }
}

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
