use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::engine_port::{PermissionDecisionPayload, PermissionDecisionScope, PermissionOption};

use super::dopamine::UnreadBadge;
use super::modal_host::UrgentModal;
use super::render_cache::StatusNoticeKind;
use super::tower_rows::TowerPermissionMode;
use super::types::{App, AppAction, FocusedPane};

pub const PERMISSION_GRACE_WINDOW: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionUiMeta {
    pub shown_at: Option<Instant>,
    pub deferred: bool,
    pub manually_deferred: bool,
    pub thread_title: Option<String>,
    pub profile_name: Option<String>,
    pub branch_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingPermission {
    pub request_id: String,
    pub description: String,
    pub thread_id: Option<String>,
    pub tool_name: Option<String>,
    pub options: Vec<PermissionOption>,
    pub selected_idx: usize,
}

impl PendingPermission {
    pub fn simple(request_id: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            request_id: request_id.into(),
            description: description.into(),
            thread_id: None,
            tool_name: None,
            options: Vec::new(),
            selected_idx: 0,
        }
    }

    pub fn find_option_id(&self, kinds: &[&str]) -> Option<String> {
        kinds.iter().find_map(|expected| {
            self.options
                .iter()
                .find(|opt| opt.kind.eq_ignore_ascii_case(expected))
                .map(|opt| opt.option_id.clone())
        })
    }

    pub fn payload_for_allow_once(&self) -> PermissionDecisionPayload {
        PermissionDecisionPayload::with_option(
            &self.request_id,
            true,
            self.find_option_id(&["allow_once"]),
            Some(PermissionDecisionScope::Once),
        )
    }

    pub fn payload_for_allow_always(&self) -> PermissionDecisionPayload {
        PermissionDecisionPayload::with_option(
            &self.request_id,
            true,
            self.find_option_id(&["allow_always"]),
            Some(PermissionDecisionScope::Always),
        )
    }

    pub fn payload_for_allow_thread(&self) -> PermissionDecisionPayload {
        PermissionDecisionPayload::with_option(
            &self.request_id,
            true,
            self.find_option_id(&["allow_always", "allow_once"]),
            Some(PermissionDecisionScope::Thread),
        )
    }

    pub fn payload_for_deny(&self) -> PermissionDecisionPayload {
        PermissionDecisionPayload::with_option(
            &self.request_id,
            false,
            self.find_option_id(&["reject_once"]),
            Some(PermissionDecisionScope::Once),
        )
    }

    pub fn payload_for_option(&self, idx: usize) -> PermissionDecisionPayload {
        if let Some(opt) = self.options.get(idx) {
            let (allow, scope) = permission_option_decision_and_scope(&opt.kind);
            PermissionDecisionPayload::with_option(
                &self.request_id,
                allow,
                Some(opt.option_id.clone()),
                Some(scope),
            )
        } else {
            PermissionDecisionPayload::with_option(
                &self.request_id,
                true,
                None,
                Some(PermissionDecisionScope::Once),
            )
        }
    }
}

pub(crate) fn permission_option_decision_and_scope(kind: &str) -> (bool, PermissionDecisionScope) {
    let normalized = kind.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "allow_once" => (true, PermissionDecisionScope::Once),
        "allow_always" => (true, PermissionDecisionScope::Always),
        "allow_thread" => (true, PermissionDecisionScope::Thread),
        "allow_session" => (true, PermissionDecisionScope::Session),
        "reject_once" => (false, PermissionDecisionScope::Once),
        "reject_always" | "deny" => (false, PermissionDecisionScope::Deny),
        _ if normalized.contains("reject") || normalized.contains("deny") => {
            let scope = if normalized.contains("always") {
                PermissionDecisionScope::Deny
            } else {
                PermissionDecisionScope::Once
            };
            (false, scope)
        }
        _ => (true, PermissionDecisionScope::Once),
    }
}

impl App {
    pub(crate) fn resolve_permission_context_meta(
        &self,
        thread_id: Option<&str>,
    ) -> PermissionUiMeta {
        let Some(tid) = thread_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return PermissionUiMeta::default();
        };
        let has_thread = self.thread_store.threads.iter().any(|t| t.id == tid);
        let meta = self.thread_store.thread_meta.get(tid);
        let thread_title = if has_thread || meta.is_some() {
            Some(self.display_title_for(tid, tid))
        } else {
            None
        };
        let profile_name = meta
            .and_then(|m| m.profile_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let branch_name = meta
            .and_then(|m| m.git_branch.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        PermissionUiMeta {
            shown_at: None,
            deferred: false,
            manually_deferred: false,
            thread_title,
            profile_name,
            branch_name,
        }
    }

    pub fn push_permission(&mut self, perm: PendingPermission) {
        let meta = self.resolve_permission_context_meta(perm.thread_id.as_deref());
        self.push_permission_with_meta(perm, meta);
    }

    pub fn push_permission_with_meta(
        &mut self,
        mut perm: PendingPermission,
        mut meta: PermissionUiMeta,
    ) {
        if self.modals.has_permission_id(&perm.request_id) {
            return;
        }
        if perm.options.is_empty() {
            perm.selected_idx = 0;
        } else {
            perm.selected_idx = perm.selected_idx.min(perm.options.len() - 1);
        }

        if let Some(ref tid) = perm.thread_id {
            self.touch_thread_activity(tid);
        }
        let is_background = perm
            .thread_id
            .as_deref()
            .is_some_and(|tid| tid != self.thread_store.active_thread_id);
        let is_typing_draft = self.interaction.focused_pane == FocusedPane::Composer
            && !self.has_active_modal()
            && !self.composer.input_buffer.trim().is_empty();

        if is_background || is_typing_draft {
            meta.deferred = true;
            meta.manually_deferred = false;
            meta.shown_at = None;
            let notice = if is_background {
                let target = perm
                    .thread_id
                    .as_deref()
                    .map(|tid| self.display_title_for(tid, tid))
                    .unwrap_or_else(|| "background thread".to_string());
                format!("Permission requested on {target} — switch thread or run :permissions")
            } else {
                "Permission requested — clear/send draft or run :permissions".to_string()
            };
            if let Some(ref tid) = perm.thread_id {
                self.mark_unread_badge(tid, UnreadBadge::Attention);
            }
            self.modals
                .permission_meta
                .insert(perm.request_id.clone(), meta);
            self.modals.deferred_permissions.push_back(perm);
            self.set_typed_notice(StatusNoticeKind::Warning, notice, None);
            return;
        }

        self.modals.push_permission_with_meta(perm, meta);
    }

    pub fn expire_active_permission_grace_for_test(&mut self) {
        let Some(req_id) = self
            .modals
            .active_permission()
            .map(|p| p.request_id.clone())
        else {
            return;
        };
        let meta = self.modals.permission_meta.entry(req_id).or_default();
        meta.shown_at = Some(Instant::now() - PERMISSION_GRACE_WINDOW - Duration::from_millis(50));
    }

    fn is_active_permission_in_grace(&self) -> bool {
        let Some(perm) = self.modals.active_permission() else {
            return false;
        };
        self.modals
            .permission_meta(&perm.request_id)
            .and_then(|m| m.shown_at)
            .is_some_and(|shown| shown.elapsed() < PERMISSION_GRACE_WINDOW)
    }

    pub fn defer_active_permission(&mut self) {
        if !matches!(
            self.modals.urgent_queue.front(),
            Some(UrgentModal::Permission(_))
        ) {
            return;
        }
        self.modals.permission_scroll_offset = 0;
        self.modals.permission_max_scroll = 0;
        let Some(UrgentModal::Permission(perm)) = self.modals.urgent_queue.pop_front() else {
            return;
        };
        let meta = self
            .modals
            .permission_meta
            .entry(perm.request_id.clone())
            .or_default();
        meta.deferred = true;
        meta.manually_deferred = true;
        meta.shown_at = None;
        if let Some(ref tid) = perm.thread_id {
            self.mark_unread_badge(tid, UnreadBadge::Attention);
        }
        self.modals.deferred_permissions.push_back(perm);
        self.modals.stamp_front_permission_shown();
        self.set_typed_notice(
            StatusNoticeKind::Warning,
            "Permission deferred — run :permissions to review",
            None,
        );
    }

    pub fn open_deferred_permissions(&mut self) {
        if self.modals.deferred_permissions.is_empty() {
            if self.modals.active_permission().is_none() {
                self.set_typed_notice(StatusNoticeKind::Info, "No deferred permissions", None);
            }
            return;
        }
        let active_id = self.thread_store.active_thread_id.clone();
        let all = std::mem::take(&mut self.modals.deferred_permissions);
        let (matching, rest): (Vec<_>, Vec<_>) = all
            .into_iter()
            .partition(|p| p.thread_id.as_deref() == Some(active_id.as_str()));
        for perm in matching.into_iter().chain(rest) {
            let meta = self
                .modals
                .permission_meta
                .remove(&perm.request_id)
                .unwrap_or_else(|| self.resolve_permission_context_meta(perm.thread_id.as_deref()));
            self.modals.push_permission_with_meta(perm, meta);
        }
        self.clear_status_notice();
    }

    pub(crate) fn promote_eligible_deferred_permissions(&mut self) {
        if self.has_active_modal() || self.modals.deferred_permissions.is_empty() {
            return;
        }
        let is_typing_draft = self.interaction.focused_pane == FocusedPane::Composer
            && !self.composer.input_buffer.trim().is_empty();
        if is_typing_draft {
            return;
        }
        let active_id = self.thread_store.active_thread_id.clone();
        let all = std::mem::take(&mut self.modals.deferred_permissions);
        let mut promoted = false;
        for perm in all {
            let manually_deferred = self
                .modals
                .permission_meta(&perm.request_id)
                .is_some_and(|m| m.manually_deferred);
            let matches_active = perm.thread_id.as_deref().is_none_or(|tid| tid == active_id);
            if !manually_deferred && matches_active {
                let meta = self
                    .modals
                    .permission_meta
                    .remove(&perm.request_id)
                    .unwrap_or_else(|| {
                        self.resolve_permission_context_meta(perm.thread_id.as_deref())
                    });
                self.modals.push_permission_with_meta(perm, meta);
                promoted = true;
            } else {
                self.modals.deferred_permissions.push_back(perm);
            }
        }
        if promoted {
            self.clear_status_notice();
        }
    }

    pub(crate) fn purge_permissions_for_thread(&mut self, thread_id: &str) {
        if self.modals.purge_permissions_for_thread(thread_id) {
            self.clear_unread_badge(thread_id);
            self.promote_eligible_deferred_permissions();
        }
    }

    pub fn resolve_active_permission_payload(&mut self, payload: PermissionDecisionPayload) {
        if let Some(resolved) = self.modals.take_active_permission() {
            self.pending_actions
                .push_back(AppAction::ResolvePermissionDecision(payload));
            if let Some(ref tid) = resolved.thread_id {
                let now_ms = crate::status::now_epoch_ms();
                self.thread_store.touch_acp_activity_at(tid, now_ms);
                self.touch_thread_activity_at(tid, now_ms);
                if !self.thread_has_pending_permission(tid) {
                    self.clear_unread_badge(tid);
                }
            }
            self.promote_eligible_deferred_permissions();
        }
    }

    pub fn resolve_active_permission(&mut self, approved: bool) {
        let Some(perm) = self.modals.active_permission() else {
            return;
        };
        let payload = if approved {
            perm.payload_for_allow_once()
        } else {
            perm.payload_for_deny()
        };
        self.resolve_active_permission_payload(payload);
    }

    pub fn resolve_permission_by_request_id(
        &mut self,
        request_id: &str,
        mode: TowerPermissionMode,
    ) -> bool {
        let Some(resolved) = self.modals.take_permission_by_request_id(request_id) else {
            return false;
        };
        let payload = match mode {
            TowerPermissionMode::AllowOnce => resolved.payload_for_allow_once(),
            TowerPermissionMode::AllowSession => resolved.payload_for_allow_always(),
            TowerPermissionMode::AllowThread => resolved.payload_for_allow_thread(),
            TowerPermissionMode::Deny => resolved.payload_for_deny(),
        };
        self.pending_actions
            .push_back(AppAction::ResolvePermissionDecision(payload));
        if let Some(ref tid) = resolved.thread_id {
            let now_ms = crate::status::now_epoch_ms();
            self.thread_store.touch_acp_activity_at(tid, now_ms);
            self.touch_thread_activity_at(tid, now_ms);
            if !self.modals.has_permission_for_thread(tid)
                && self.dopamine.unread_badges.get(tid).copied() == Some(UnreadBadge::Attention)
            {
                self.clear_unread_badge(tid);
            }
        }
        self.promote_eligible_deferred_permissions();
        true
    }

    pub(super) fn handle_key_permission_modal(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_ctrl_alt = !ctrl && !alt;

        if self.modals.active_permission().is_none() {
            return;
        }

        match (key.code, shift) {
            (KeyCode::Char('y' | 'Y'), _) if no_ctrl_alt => {
                if self.is_active_permission_in_grace() {
                    return;
                }
                if let Some(perm) = self.modals.active_permission() {
                    let payload = perm.payload_for_allow_once();
                    self.resolve_active_permission_payload(payload);
                }
            }
            (KeyCode::Char('a' | 'A'), _) if no_ctrl_alt => {
                if self.is_active_permission_in_grace() {
                    return;
                }
                if let Some(perm) = self.modals.active_permission() {
                    let payload = perm.payload_for_allow_always();
                    self.resolve_active_permission_payload(payload);
                }
            }
            (KeyCode::Char('t' | 'T'), _) if no_ctrl_alt => {
                if self.is_active_permission_in_grace() {
                    return;
                }
                if let Some(perm) = self.modals.active_permission() {
                    let payload = perm.payload_for_allow_thread();
                    self.resolve_active_permission_payload(payload);
                }
            }
            (KeyCode::Char('n' | 'N'), _) if no_ctrl_alt => {
                if self.is_active_permission_in_grace() {
                    return;
                }
                if let Some(perm) = self.modals.active_permission() {
                    let payload = perm.payload_for_deny();
                    self.resolve_active_permission_payload(payload);
                }
            }
            (KeyCode::Esc, _) if no_ctrl_alt => {
                self.defer_active_permission();
            }
            (KeyCode::Char('c' | 'C'), _) if ctrl && !alt => {
                if let Some(perm) = self.modals.active_permission() {
                    let payload = perm.payload_for_deny();
                    self.resolve_active_permission_payload(payload);
                }
            }
            (KeyCode::PageUp, _) if no_ctrl_alt => {
                self.modals.permission_scroll_offset =
                    self.modals.permission_scroll_offset.saturating_sub(8);
            }
            (KeyCode::PageDown, _) if no_ctrl_alt => {
                self.modals.permission_scroll_offset = self
                    .modals
                    .permission_scroll_offset
                    .saturating_add(8)
                    .min(self.modals.permission_max_scroll);
            }
            (KeyCode::Char('u' | 'U'), _) if ctrl && !alt => {
                self.modals.permission_scroll_offset =
                    self.modals.permission_scroll_offset.saturating_sub(8);
            }
            (KeyCode::Char('d' | 'D'), _) if ctrl && !alt => {
                self.modals.permission_scroll_offset = self
                    .modals
                    .permission_scroll_offset
                    .saturating_add(8)
                    .min(self.modals.permission_max_scroll);
            }
            (KeyCode::Char('b' | 'B'), _) if ctrl && !alt => {
                self.modals.permission_scroll_offset =
                    self.modals.permission_scroll_offset.saturating_sub(16);
            }
            (KeyCode::Char('f' | 'F'), _) if ctrl && !alt => {
                self.modals.permission_scroll_offset = self
                    .modals
                    .permission_scroll_offset
                    .saturating_add(16)
                    .min(self.modals.permission_max_scroll);
            }
            (KeyCode::Up, true) if no_ctrl_alt => {
                self.modals.permission_scroll_offset =
                    self.modals.permission_scroll_offset.saturating_sub(1);
            }
            (KeyCode::Down, true) if no_ctrl_alt => {
                self.modals.permission_scroll_offset = self
                    .modals
                    .permission_scroll_offset
                    .saturating_add(1)
                    .min(self.modals.permission_max_scroll);
            }
            (KeyCode::Home, _) if no_ctrl_alt => {
                self.modals.permission_scroll_offset = 0;
            }
            (KeyCode::End, _) if no_ctrl_alt => {
                self.modals.permission_scroll_offset = self.modals.permission_max_scroll;
            }
            (KeyCode::Up, false) | (KeyCode::Char('k' | 'K'), _) if no_ctrl_alt => {
                let mut scroll = self.modals.permission_scroll_offset;
                let mut used_scroll = false;
                if let Some(perm) = self.modals.active_permission_mut() {
                    if perm.options.is_empty() {
                        scroll = scroll.saturating_sub(1);
                        used_scroll = true;
                    } else {
                        perm.selected_idx = perm.selected_idx.saturating_sub(1);
                    }
                }
                if used_scroll {
                    self.modals.permission_scroll_offset = scroll;
                }
            }
            (KeyCode::Down, false) | (KeyCode::Char('j' | 'J'), _) if no_ctrl_alt => {
                let max_scroll = self.modals.permission_max_scroll;
                let mut scroll = self.modals.permission_scroll_offset;
                let mut used_scroll = false;
                if let Some(perm) = self.modals.active_permission_mut() {
                    if perm.options.is_empty() {
                        scroll = scroll.saturating_add(1).min(max_scroll);
                        used_scroll = true;
                    } else {
                        perm.selected_idx = (perm.selected_idx + 1).min(perm.options.len() - 1);
                    }
                }
                if used_scroll {
                    self.modals.permission_scroll_offset = scroll;
                }
            }
            (KeyCode::Enter, _) if no_ctrl_alt => {
                if self.is_active_permission_in_grace() {
                    return;
                }
                if let Some(perm) = self.modals.active_permission() {
                    let idx = if perm.options.is_empty() {
                        0
                    } else {
                        perm.selected_idx.min(perm.options.len() - 1)
                    };
                    let payload = perm.payload_for_option(idx);
                    self.resolve_active_permission_payload(payload);
                }
            }
            (KeyCode::Char(c @ '1'..='9'), false) if no_ctrl_alt => {
                if self.is_active_permission_in_grace() {
                    return;
                }
                if let Some(perm) = self.modals.active_permission() {
                    let idx = (c as u8 - b'1') as usize;
                    if idx < perm.options.len() {
                        let payload = perm.payload_for_option(idx);
                        self.resolve_active_permission_payload(payload);
                    }
                }
            }
            _ => {}
        }
    }
}
