use std::collections::HashSet;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::engine_port::ProfileSummary;
use crate::ui::compute_ordered_thread_entries;

use super::types::{App, AppAction, FocusedPane, OverlayModal, SidebarView, UrgentModal};
use super::workspace_label::effective_thread_workspace_path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfilePickerModal {
    pub profiles: Vec<ProfileSummary>,
    pub selected_idx: usize,
    pub default_profile: String,
    pub cwd_override: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingProfileEnterConfirm {
    pub target_thread_id: String,
    pub target_profile: String,
    pub badge: String,
    pub badge_tone: Option<String>,
    pub enter_write: bool,
}

fn normalize_profile_name(raw: Option<&str>) -> String {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "default".to_string())
}

impl App {
    pub fn set_profiles(&mut self, profiles: Vec<ProfileSummary>) {
        if let Some(def) = profiles.iter().find(|p| p.is_default) {
            self.ui_prefs.default_profile = normalize_profile_name(Some(&def.name));
        }
        self.ui_prefs.profiles = profiles;
        let fallback_profiles = if self.ui_prefs.profiles.is_empty() {
            vec![ProfileSummary {
                name: "default".to_string(),
                backend: "host".to_string(),
                is_default: true,
                ..ProfileSummary::default()
            }]
        } else {
            self.ui_prefs.profiles.clone()
        };
        let default_profile = self.ui_prefs.default_profile.clone();
        if let Some(picker) = self.modals.profile_picker_mut() {
            picker.profiles = fallback_profiles;
            picker.default_profile = default_profile;
            picker.selected_idx = picker
                .selected_idx
                .min(picker.profiles.len().saturating_sub(1));
        }
    }

    pub fn has_named_profiles(&self) -> bool {
        self.ui_prefs.profiles.len() > 1
            || self
                .ui_prefs
                .profiles
                .iter()
                .any(|p| !p.name.trim().eq_ignore_ascii_case("default"))
            || self.thread_store.thread_meta.values().any(|m| {
                m.profile_id
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|p| !p.is_empty() && !p.eq_ignore_ascii_case("default"))
            })
    }

    pub fn is_depth_zero_thread(&self, thread_id: &str) -> bool {
        match self
            .thread_store
            .thread_meta
            .get(thread_id)
            .and_then(|m| m.parent_thread_id.as_deref())
            .map(str::trim)
            .filter(|pid| !pid.is_empty())
        {
            None => true,
            Some(pid) => pid == thread_id || !self.thread_store.contains_thread(pid),
        }
    }

    pub fn is_profile_root(&self, thread_id: &str) -> bool {
        self.is_group_thread(thread_id)
            && self.is_depth_zero_thread(thread_id)
            && self
                .thread_store
                .thread_meta
                .get(thread_id)
                .and_then(|m| m.profile_id.as_deref())
                .map(str::trim)
                .is_some_and(|p| !p.is_empty())
    }

    pub fn root_thread_id_for(&self, thread_id: &str) -> String {
        let mut cur = thread_id.to_string();
        let mut visited = HashSet::new();
        while visited.insert(cur.clone()) {
            if let Some(pid) = self
                .thread_store
                .thread_meta
                .get(&cur)
                .and_then(|m| m.parent_thread_id.as_deref())
                .map(str::trim)
                .filter(|pid| {
                    !pid.is_empty() && *pid != cur && self.thread_store.contains_thread(pid)
                })
            {
                cur = pid.to_string();
            } else {
                break;
            }
        }
        cur
    }

    pub fn effective_thread_profile(&self, thread_id: &str) -> String {
        if thread_id.is_empty() {
            return "default".to_string();
        }
        let root_id = self.root_thread_id_for(thread_id);
        let from_root = self
            .thread_store
            .thread_meta
            .get(&root_id)
            .and_then(|m| m.profile_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let from_self = self
            .thread_store
            .thread_meta
            .get(thread_id)
            .and_then(|m| m.profile_id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        normalize_profile_name(from_root.or(from_self))
    }

    pub fn profile_display_meta(
        &self,
        thread_id: &str,
        profile_id: &str,
    ) -> (String, Option<String>, bool) {
        let root_id = self.root_thread_id_for(thread_id);
        let root_meta = self.thread_store.thread_meta.get(&root_id);
        let self_meta = self.thread_store.thread_meta.get(thread_id);
        let summary = self
            .ui_prefs
            .profiles
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(profile_id));

        let badge = root_meta
            .and_then(|m| m.profile_badge.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self_meta
                    .and_then(|m| m.profile_badge.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                summary
                    .and_then(|p| p.badge.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .map(str::to_string)
            .unwrap_or_else(|| profile_id.to_ascii_uppercase());

        let tone = root_meta
            .and_then(|m| m.profile_badge_tone.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self_meta
                    .and_then(|m| m.profile_badge_tone.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .map(str::to_string)
            .or_else(|| summary.map(|p| p.badge_tone.as_str().to_string()));

        let prompt_on_enter = root_meta.is_some_and(|m| m.profile_prompt_on_enter)
            || self_meta.is_some_and(|m| m.profile_prompt_on_enter)
            || summary.is_some_and(|p| p.prompt_on_enter);

        (badge, tone, prompt_on_enter)
    }

    pub fn resolve_activation_target(&self, selected_or_root_id: &str) -> String {
        if !self.is_group_thread(selected_or_root_id)
            || !self.is_depth_zero_thread(selected_or_root_id)
        {
            return selected_or_root_id.to_string();
        }
        let ordered = compute_ordered_thread_entries(
            &self.thread_store.threads,
            &self.thread_store.thread_meta,
        );
        let Some(root_pos) = ordered.iter().position(|e| {
            self.thread_store.threads[e.index].id == selected_or_root_id && e.depth == 0
        }) else {
            return selected_or_root_id.to_string();
        };
        let end_pos = (root_pos + 1..ordered.len())
            .find(|&i| ordered[i].depth == 0)
            .unwrap_or(ordered.len());
        let non_group_descendants: Vec<&str> = ordered[root_pos + 1..end_pos]
            .iter()
            .map(|e| self.thread_store.threads[e.index].id.as_str())
            .filter(|id| !self.is_group_thread(id))
            .collect();
        if non_group_descendants.is_empty() {
            return selected_or_root_id.to_string();
        }
        if let Some(last) = self
            .thread_store
            .last_visited_child
            .get(selected_or_root_id)
        {
            if non_group_descendants.contains(&last.as_str()) {
                return last.clone();
            }
        }
        non_group_descendants
            .iter()
            .copied()
            .find(|id| {
                self.thread_store
                    .thread_meta
                    .get(*id)
                    .and_then(|m| m.parent_thread_id.as_deref())
                    == Some(selected_or_root_id)
            })
            .unwrap_or(non_group_descendants[0])
            .to_string()
    }

    pub(crate) fn record_last_visited_child_for_switch(&mut self, prev_id: &str, next_id: &str) {
        if !prev_id.is_empty() && !self.is_group_thread(prev_id) {
            let prev_root = self.root_thread_id_for(prev_id);
            if prev_root != prev_id && self.is_group_thread(&prev_root) {
                self.thread_store
                    .last_visited_child
                    .insert(prev_root, prev_id.to_string());
            }
        }
        if !next_id.is_empty() && !self.is_group_thread(next_id) {
            let next_root = self.root_thread_id_for(next_id);
            if next_root != next_id && self.is_group_thread(&next_root) {
                self.thread_store
                    .last_visited_child
                    .insert(next_root, next_id.to_string());
            }
        }
    }

    pub(crate) fn apply_activated_thread_focus(
        &mut self,
        target_id: &str,
        enter_write: bool,
    ) -> bool {
        if target_id.is_empty() || !self.thread_store.contains_thread(target_id) {
            return false;
        }
        self.clear_inspected_subagent();
        if target_id != self.thread_store.active_thread_id {
            self.switch_thread(target_id);
        } else {
            self.split.sync_active_selection(target_id);
        }
        if self.split.is_split() {
            self.split
                .align_focus_with_active(Some(&self.thread_store.active_thread_id));
        }
        self.worktree_panel.sidebar_view = SidebarView::Grein;
        if self.is_group_thread(target_id) {
            self.interaction.focused_pane = FocusedPane::Tree;
            self.ui_prefs.sidebar_hidden = false;
        } else if enter_write {
            self.interaction.focused_pane = if self.is_terminal_thread(target_id) {
                FocusedPane::Terminal
            } else {
                FocusedPane::Composer
            };
        } else {
            self.sync_focus_for_active_thread();
        }
        self.sync_focus_out();
        self.maybe_queue_terminal_resize();
        true
    }

    pub fn request_activate_thread(&mut self, target_id: &str, enter_write: bool) -> bool {
        if target_id.is_empty() || !self.thread_store.contains_thread(target_id) {
            return false;
        }
        if target_id != self.thread_store.active_thread_id {
            let current_profile =
                self.effective_thread_profile(&self.thread_store.active_thread_id);
            let target_profile = self.effective_thread_profile(target_id);
            if target_profile != current_profile {
                let (badge, badge_tone, prompt_on_enter) =
                    self.profile_display_meta(target_id, &target_profile);
                if prompt_on_enter {
                    self.clear_pane_selection_dragging();
                    self.modals.set_profile_enter(PendingProfileEnterConfirm {
                        target_thread_id: target_id.to_string(),
                        target_profile,
                        badge,
                        badge_tone,
                        enter_write,
                    });
                    return false;
                }
            }
        }
        self.apply_activated_thread_focus(target_id, enter_write)
    }

    pub fn open_profile_picker(&mut self, cwd_override: Option<String>) {
        self.prepare_for_modal();
        let profiles = if self.ui_prefs.profiles.is_empty() {
            vec![ProfileSummary {
                name: "default".to_string(),
                backend: "host".to_string(),
                is_default: true,
                ..ProfileSummary::default()
            }]
        } else {
            self.ui_prefs.profiles.clone()
        };
        let active_prof = self.effective_thread_profile(&self.thread_store.active_thread_id);
        let selected_idx = profiles
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(&active_prof))
            .or_else(|| {
                profiles.iter().position(|p| {
                    p.name.eq_ignore_ascii_case(&self.ui_prefs.default_profile) || p.is_default
                })
            })
            .unwrap_or(0);
        self.modals.active = Some(OverlayModal::ProfilePicker(ProfilePickerModal {
            profiles,
            selected_idx,
            default_profile: self.ui_prefs.default_profile.clone(),
            cwd_override,
        }));
    }

    pub fn find_existing_root_for_profile(&self, profile_name: &str) -> Option<String> {
        let target = normalize_profile_name(Some(profile_name));
        let active_ws = (!self.thread_store.active_thread_id.is_empty())
            .then(|| {
                let active_root = self.root_thread_id_for(&self.thread_store.active_thread_id);
                effective_thread_workspace_path(self.thread_store.thread_meta.get(&active_root))
                    .or_else(|| {
                        effective_thread_workspace_path(
                            self.thread_store
                                .thread_meta
                                .get(&self.thread_store.active_thread_id),
                        )
                    })
            })
            .flatten()
            .map(str::to_string);

        let ordered = compute_ordered_thread_entries(
            &self.thread_store.threads,
            &self.thread_store.thread_meta,
        );
        let depth_zero_ids: Vec<&str> = if ordered.is_empty() {
            self.thread_store
                .threads
                .iter()
                .filter(|t| self.is_depth_zero_thread(&t.id))
                .map(|t| t.id.as_str())
                .collect()
        } else {
            ordered
                .into_iter()
                .filter(|e| e.depth == 0)
                .map(|e| self.thread_store.threads[e.index].id.as_str())
                .collect()
        };

        let mut first_match: Option<String> = None;
        for id in depth_zero_ids {
            if self.is_terminal_thread(id) {
                continue;
            }
            if !self
                .effective_thread_profile(id)
                .eq_ignore_ascii_case(&target)
            {
                continue;
            }
            if active_ws.as_deref().is_some_and(|aws| {
                effective_thread_workspace_path(self.thread_store.thread_meta.get(id)) == Some(aws)
            }) {
                return Some(id.to_string());
            }
            if first_match.is_none() {
                first_match = Some(id.to_string());
            }
        }
        first_match
    }

    pub(super) fn validate_profile_arg(&self, raw: &str) -> Result<String, String> {
        let name = normalize_profile_name(Some(raw));
        if !self.ui_prefs.profiles.is_empty()
            && !self
                .ui_prefs
                .profiles
                .iter()
                .any(|p| p.name.eq_ignore_ascii_case(&name))
        {
            return Err(format!("Unknown profile '{raw}'"));
        }
        Ok(name)
    }

    fn switch_or_create_profile_root(&mut self, profile_name: &str, cwd_override: Option<String>) {
        let name = normalize_profile_name(Some(profile_name));
        if let Some(root_id) = self.find_existing_root_for_profile(&name) {
            let resolved = self.resolve_activation_target(&root_id);
            let enter_write = self.interaction.focused_pane != FocusedPane::Tree;
            if self.request_activate_thread(&resolved, enter_write) {
                self.interaction.status_notice = Some(format!("Switched to profile '{name}'"));
            }
            return;
        }
        self.interaction.status_notice = Some(format!("Creating workspace root ({name})..."));
        self.pending_actions
            .push_back(AppAction::CreateRootWithProfile {
                title: None,
                cwd: cwd_override,
                profile_id: Some(name),
            });
    }

    pub(super) fn execute_profile_command(&mut self, rest: &str) {
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            self.open_profile_picker(None);
            return;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let head = parts.next().unwrap_or("");
        let tail = parts.next().unwrap_or("").trim();
        if head.eq_ignore_ascii_case("default") && !tail.is_empty() {
            match self.validate_profile_arg(tail) {
                Ok(name) => self.apply_local_default_profile(&name),
                Err(msg) => self.interaction.status_notice = Some(msg),
            }
            return;
        }
        if head.eq_ignore_ascii_case("new") {
            if tail.is_empty() {
                self.interaction.status_notice = Some("Usage: :profile new <name>".to_string());
                return;
            }
            match self.validate_profile_arg(tail) {
                Ok(name) => {
                    self.interaction.status_notice =
                        Some(format!("Creating workspace root ({name})..."));
                    self.pending_actions
                        .push_back(AppAction::CreateRootWithProfile {
                            title: None,
                            cwd: None,
                            profile_id: Some(name),
                        });
                }
                Err(msg) => self.interaction.status_notice = Some(msg),
            }
            return;
        }
        if head.eq_ignore_ascii_case("switch") {
            if tail.is_empty() {
                self.open_profile_picker(None);
                return;
            }
            match self.validate_profile_arg(tail) {
                Ok(name) => self.switch_or_create_profile_root(&name, None),
                Err(msg) => self.interaction.status_notice = Some(msg),
            }
            return;
        }
        match self.validate_profile_arg(trimmed) {
            Ok(name) => self.switch_or_create_profile_root(&name, None),
            Err(msg) => self.interaction.status_notice = Some(msg),
        }
    }

    pub(crate) fn apply_local_default_profile(&mut self, name: &str) {
        let normalized = normalize_profile_name(Some(name));
        self.ui_prefs.default_profile = normalized.clone();
        for p in &mut self.ui_prefs.profiles {
            p.is_default = p.name.eq_ignore_ascii_case(&normalized);
        }
        if let Some(picker) = self.modals.profile_picker_mut() {
            picker.default_profile = normalized.clone();
            for p in &mut picker.profiles {
                p.is_default = p.name.eq_ignore_ascii_case(&normalized);
            }
        }
        self.interaction.status_notice = Some(format!("Default profile: {normalized}"));
        self.pending_actions
            .push_back(AppAction::SetDefaultProfile(normalized));
    }

    pub(super) fn handle_key_profile_enter_confirm(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let no_ctrl_alt = !ctrl && !alt;
        match key.code {
            KeyCode::Char('y' | 'Y') | KeyCode::Enter if no_ctrl_alt => {
                if let Some(UrgentModal::ProfileEnterConfirm(pending)) =
                    self.modals.urgent_queue.front().cloned()
                {
                    self.modals.clear_profile_enter();
                    if self.apply_activated_thread_focus(
                        &pending.target_thread_id,
                        pending.enter_write,
                    ) {
                        self.interaction.status_notice =
                            Some(format!("Switched to profile '{}'", pending.target_profile));
                    } else {
                        self.interaction.status_notice =
                            Some("Target thread no longer exists".to_string());
                    }
                }
            }
            KeyCode::Char('n' | 'N') | KeyCode::Esc if no_ctrl_alt => {
                self.modals.clear_profile_enter();
                self.interaction.status_notice = Some("Profile switch cancelled".to_string());
            }
            KeyCode::Char('c' | 'C') if ctrl && !alt => {
                self.modals.clear_profile_enter();
                self.interaction.status_notice = Some("Profile switch cancelled".to_string());
            }
            _ => {}
        }
    }

    pub(super) fn confirm_profile_picker_selection(&mut self) {
        if let Some(OverlayModal::ProfilePicker(picker)) = self.modals.active.take() {
            if let Some(profile) = picker
                .profiles
                .get(picker.selected_idx)
                .or_else(|| picker.profiles.first())
            {
                self.switch_or_create_profile_root(&profile.name, picker.cwd_override);
            }
        }
    }

    pub(super) fn handle_key_profile_picker(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_ctrl_alt = !ctrl && !alt;
        let count = self.modals.profile_picker().map_or(0, |p| p.profiles.len());

        match (key.code, shift) {
            (KeyCode::Up, false) | (KeyCode::Char('k' | 'K'), _) if no_ctrl_alt => {
                if let Some(picker) = self.modals.profile_picker_mut() {
                    picker.selected_idx = picker.selected_idx.saturating_sub(1);
                }
            }
            (KeyCode::Char('p' | 'P'), _) if ctrl && !alt => {
                if let Some(picker) = self.modals.profile_picker_mut() {
                    picker.selected_idx = picker.selected_idx.saturating_sub(1);
                }
            }
            (KeyCode::Down, false) | (KeyCode::Char('j' | 'J'), _) if no_ctrl_alt => {
                if let Some(picker) = self.modals.profile_picker_mut() {
                    if count > 0 {
                        picker.selected_idx = (picker.selected_idx + 1).min(count - 1);
                    }
                }
            }
            (KeyCode::Char('n' | 'N'), _) if ctrl && !alt => {
                if let Some(picker) = self.modals.profile_picker_mut() {
                    if count > 0 {
                        picker.selected_idx = (picker.selected_idx + 1).min(count - 1);
                    }
                }
            }
            (KeyCode::PageUp, false) if no_ctrl_alt => {
                if let Some(picker) = self.modals.profile_picker_mut() {
                    picker.selected_idx = picker.selected_idx.saturating_sub(10);
                }
            }
            (KeyCode::PageDown, false) if no_ctrl_alt => {
                if let Some(picker) = self.modals.profile_picker_mut() {
                    if count > 0 {
                        picker.selected_idx = (picker.selected_idx + 10).min(count - 1);
                    }
                }
            }
            (KeyCode::Home, _) if no_ctrl_alt => {
                if let Some(picker) = self.modals.profile_picker_mut() {
                    picker.selected_idx = 0;
                }
            }
            (KeyCode::End, _) if no_ctrl_alt => {
                if let Some(picker) = self.modals.profile_picker_mut() {
                    if count > 0 {
                        picker.selected_idx = count - 1;
                    }
                }
            }
            (KeyCode::Enter, _) if no_ctrl_alt => {
                self.confirm_profile_picker_selection();
            }
            (KeyCode::Char('n' | 'N'), _) if no_ctrl_alt => {
                if let Some(OverlayModal::ProfilePicker(picker)) = self.modals.active.take() {
                    if let Some(profile) = picker
                        .profiles
                        .get(picker.selected_idx)
                        .or_else(|| picker.profiles.first())
                    {
                        self.interaction.status_notice =
                            Some(format!("Creating workspace root ({})...", profile.name));
                        self.pending_actions
                            .push_back(AppAction::CreateRootWithProfile {
                                title: None,
                                cwd: picker.cwd_override,
                                profile_id: Some(profile.name.clone()),
                            });
                    }
                }
            }
            (KeyCode::Esc | KeyCode::Char('q' | 'Q'), _) if no_ctrl_alt => {
                self.modals.active = None;
            }
            (KeyCode::Char('c' | 'C'), _) if ctrl && !alt => {
                self.modals.active = None;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::ThreadItem;
    use crate::engine_port::ThreadMeta;

    fn make_item(id: &str) -> ThreadItem {
        ThreadItem {
            id: id.to_string(),
            title: id.to_string(),
            custom_name: None,
            anchors: Vec::new(),
        }
    }

    #[test]
    fn root_and_depth_zero_use_indexed_lookup_and_handle_orphans_and_cycles() {
        let mut app = App::default();
        app.thread_store.push_thread(make_item("root"));
        app.thread_store.push_thread(make_item("child"));
        app.thread_store.push_thread(make_item("grandchild"));
        app.thread_store.push_thread(make_item("orphan"));
        app.thread_store.push_thread(make_item("cyc-a"));
        app.thread_store.push_thread(make_item("cyc-b"));

        app.thread_store.thread_meta.insert(
            "child".to_string(),
            ThreadMeta {
                thread_id: "child".to_string(),
                parent_thread_id: Some("root".to_string()),
                ..ThreadMeta::default()
            },
        );
        app.thread_store.thread_meta.insert(
            "grandchild".to_string(),
            ThreadMeta {
                thread_id: "grandchild".to_string(),
                parent_thread_id: Some("child".to_string()),
                ..ThreadMeta::default()
            },
        );
        app.thread_store.thread_meta.insert(
            "orphan".to_string(),
            ThreadMeta {
                thread_id: "orphan".to_string(),
                parent_thread_id: Some("missing-parent".to_string()),
                ..ThreadMeta::default()
            },
        );
        app.thread_store.thread_meta.insert(
            "cyc-a".to_string(),
            ThreadMeta {
                thread_id: "cyc-a".to_string(),
                parent_thread_id: Some("cyc-b".to_string()),
                ..ThreadMeta::default()
            },
        );
        app.thread_store.thread_meta.insert(
            "cyc-b".to_string(),
            ThreadMeta {
                thread_id: "cyc-b".to_string(),
                parent_thread_id: Some("cyc-a".to_string()),
                ..ThreadMeta::default()
            },
        );

        assert!(app.is_depth_zero_thread("root"));
        assert!(app.is_depth_zero_thread("orphan"));
        assert!(!app.is_depth_zero_thread("child"));
        assert_eq!(app.root_thread_id_for("grandchild"), "root");
        assert_eq!(app.root_thread_id_for("orphan"), "orphan");
        assert_eq!(app.root_thread_id_for("cyc-a"), "cyc-a");
    }
}
