use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::engine_port::{PermissionDecisionPayload, PermissionDecisionScope, PermissionOption};

use super::types::{App, AppAction};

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
    pub fn push_permission(&mut self, mut perm: PendingPermission) {
        if perm.options.is_empty() {
            perm.selected_idx = 0;
        } else {
            perm.selected_idx = perm.selected_idx.min(perm.options.len() - 1);
        }
        if let Some(active) = &self.pending_permission {
            if active.request_id == perm.request_id {
                return;
            }
        }
        if self
            .pending_permissions
            .iter()
            .any(|p| p.request_id == perm.request_id)
        {
            return;
        }
        if self.pending_permission.is_none() {
            self.pending_permission = Some(perm);
        } else {
            self.pending_permissions.push_back(perm);
        }
    }

    pub fn resolve_active_permission_payload(&mut self, payload: PermissionDecisionPayload) {
        if self.pending_permission.take().is_some() {
            self.pending_actions
                .push_back(AppAction::ResolvePermissionDecision(payload));
            self.pending_permission = self.pending_permissions.pop_front();
        }
    }

    pub fn resolve_active_permission(&mut self, approved: bool) {
        let Some(perm) = self.pending_permission.as_ref() else {
            return;
        };
        let payload = if approved {
            perm.payload_for_allow_once()
        } else {
            perm.payload_for_deny()
        };
        self.resolve_active_permission_payload(payload);
    }

    pub(super) fn handle_key_permission_modal(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_ctrl_alt = !ctrl && !alt;

        let Some(perm) = self.pending_permission.as_mut() else {
            return;
        };

        match (key.code, shift) {
            (KeyCode::Char('y' | 'Y'), _) if no_ctrl_alt => {
                let payload = perm.payload_for_allow_once();
                self.resolve_active_permission_payload(payload);
            }
            (KeyCode::Char('a' | 'A'), _) if no_ctrl_alt => {
                let payload = perm.payload_for_allow_always();
                self.resolve_active_permission_payload(payload);
            }
            (KeyCode::Char('t' | 'T'), _) if no_ctrl_alt => {
                let payload = perm.payload_for_allow_thread();
                self.resolve_active_permission_payload(payload);
            }
            (KeyCode::Char('n' | 'N') | KeyCode::Esc, _) if no_ctrl_alt => {
                let payload = perm.payload_for_deny();
                self.resolve_active_permission_payload(payload);
            }
            (KeyCode::Char('c' | 'C'), _) if ctrl && !alt => {
                let payload = perm.payload_for_deny();
                self.resolve_active_permission_payload(payload);
            }
            (KeyCode::Up, false) | (KeyCode::Char('k' | 'K'), _) if no_ctrl_alt => {
                if !perm.options.is_empty() {
                    perm.selected_idx = perm.selected_idx.saturating_sub(1);
                }
            }
            (KeyCode::Down, false) | (KeyCode::Char('j' | 'J'), _) if no_ctrl_alt => {
                if !perm.options.is_empty() {
                    perm.selected_idx = (perm.selected_idx + 1).min(perm.options.len() - 1);
                }
            }
            (KeyCode::Enter, _) if no_ctrl_alt => {
                let idx = if perm.options.is_empty() {
                    0
                } else {
                    perm.selected_idx.min(perm.options.len() - 1)
                };
                let payload = perm.payload_for_option(idx);
                self.resolve_active_permission_payload(payload);
            }
            (KeyCode::Char(c @ '1'..='9'), false) if no_ctrl_alt => {
                let idx = (c as u8 - b'1') as usize;
                if idx < perm.options.len() {
                    let payload = perm.payload_for_option(idx);
                    self.resolve_active_permission_payload(payload);
                }
            }
            _ => {}
        }
    }
}
