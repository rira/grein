use std::collections::{HashMap, VecDeque};

use crate::engine_port::AgentConfigChoice;
use crate::split::PinSlotPickerModal;
use crate::theme::ThemePickerModal;
use crate::ui::SingleLineInput;

use super::permissions::{PendingPermission, PermissionUiMeta};
use super::profiles::{PendingProfileEnterConfirm, ProfilePickerModal};
use super::quick_switcher::QuickSwitcherModal;
use super::race_modal::RaceLaunchModalState;
use super::session_picker::SessionPickerModal;
use super::side_question::SideQuestionModal;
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
    SideQuestion,
    RaceLaunch,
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
    SideQuestion(SideQuestionModal),
    RaceLaunch(RaceLaunchModalState),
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
            Self::SideQuestion(_) => ActiveModal::SideQuestion,
            Self::RaceLaunch(_) => ActiveModal::RaceLaunch,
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
    pub side_question_seq: u64,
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
        let meta = self
            .permission_meta
            .entry(front.request_id.clone())
            .or_default();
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

    pub fn pending_permission_for_thread(
        &self,
        thread_id: &str,
    ) -> Option<(&PendingPermission, Option<&PermissionUiMeta>)> {
        let from_urgent = self.urgent_queue.iter().find_map(|u| match u {
            UrgentModal::Permission(p) if p.thread_id.as_deref() == Some(thread_id) => Some(p),
            _ => None,
        });
        let perm = from_urgent.or_else(|| {
            self.deferred_permissions
                .iter()
                .find(|p| p.thread_id.as_deref() == Some(thread_id))
        })?;
        Some((perm, self.permission_meta.get(&perm.request_id)))
    }

    pub fn all_pending_permissions(&self) -> Vec<(&PendingPermission, Option<&PermissionUiMeta>)> {
        let mut out = Vec::new();
        for item in &self.urgent_queue {
            if let UrgentModal::Permission(perm) = item {
                out.push((perm, self.permission_meta.get(&perm.request_id)));
            }
        }
        for perm in &self.deferred_permissions {
            out.push((perm, self.permission_meta.get(&perm.request_id)));
        }
        out
    }

    pub fn take_permission_by_request_id(&mut self, request_id: &str) -> Option<PendingPermission> {
        if let Some(pos) = self
            .urgent_queue
            .iter()
            .position(|u| matches!(u, UrgentModal::Permission(p) if p.request_id == request_id))
        {
            if pos == 0 {
                return self.take_active_permission();
            }
            if let Some(UrgentModal::Permission(perm)) = self.urgent_queue.remove(pos) {
                self.permission_meta.remove(&perm.request_id);
                return Some(perm);
            }
        }
        if let Some(pos) = self
            .deferred_permissions
            .iter()
            .position(|p| p.request_id == request_id)
        {
            if let Some(perm) = self.deferred_permissions.remove(pos) {
                self.permission_meta.remove(&perm.request_id);
                return Some(perm);
            }
        }
        None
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

    pub fn side_question(&self) -> Option<&SideQuestionModal> {
        match self.active.as_ref() {
            Some(OverlayModal::SideQuestion(sq)) => Some(sq),
            _ => None,
        }
    }

    pub fn side_question_mut(&mut self) -> Option<&mut SideQuestionModal> {
        match self.active.as_mut() {
            Some(OverlayModal::SideQuestion(sq)) => Some(sq),
            _ => None,
        }
    }

    pub fn race_launch(&self) -> Option<&RaceLaunchModalState> {
        match self.active.as_ref() {
            Some(OverlayModal::RaceLaunch(r)) => Some(r),
            _ => None,
        }
    }

    pub fn race_launch_mut(&mut self) -> Option<&mut RaceLaunchModalState> {
        match self.active.as_mut() {
            Some(OverlayModal::RaceLaunch(r)) => Some(r),
            _ => None,
        }
    }

    pub(crate) fn next_side_question_seq(&mut self) -> u64 {
        self.side_question_seq = self.side_question_seq.wrapping_add(1);
        self.side_question_seq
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
            Some(OverlayModal::RaceLaunch(r)) => r.parent_thread_id == thread_id,
            _ => false,
        };
        if clear_overlay {
            self.active = None;
        }
    }

    pub fn purge_permissions_for_thread(&mut self, thread_id: &str) -> bool {
        let active_matched = self
            .active_permission()
            .is_some_and(|p| p.thread_id.as_deref() == Some(thread_id));
        let mut removed_ids = Vec::new();
        self.urgent_queue.retain(|u| match u {
            UrgentModal::Permission(p) if p.thread_id.as_deref() == Some(thread_id) => {
                removed_ids.push(p.request_id.clone());
                false
            }
            _ => true,
        });
        self.deferred_permissions.retain(|p| {
            if p.thread_id.as_deref() == Some(thread_id) {
                removed_ids.push(p.request_id.clone());
                false
            } else {
                true
            }
        });
        if removed_ids.is_empty() {
            return false;
        }
        for id in &removed_ids {
            self.permission_meta.remove(id);
        }
        if active_matched {
            self.permission_scroll_offset = 0;
            self.permission_max_scroll = 0;
        }
        self.stamp_front_permission_shown();
        true
    }
}
