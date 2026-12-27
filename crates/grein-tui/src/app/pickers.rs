use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::engine_port::{AgentConfigChoice, AgentConfigOption, UserPreferencesSnapshot};
use crate::keymap::{resolve_provider, Keymap};
use crate::theme::{SettingsModalTab, ThemePalette, ThemePreset};

use super::editing::is_paste_key;
use super::threads::normalize_custom_name;
use super::types::{
    App, AppAction, ConfigPickerModal, FocusedPane, OverlayModal, RenamePromptState, SidebarView,
};

pub(crate) fn is_config_option_kind(opt: &AgentConfigOption, kind: &str) -> bool {
    let id = opt.id.to_ascii_lowercase();
    let cat = opt.category.as_deref().unwrap_or("").to_ascii_lowercase();
    match kind {
        "model" => id == "model" || cat == "model",
        "mode" => id == "mode" || cat == "mode",
        "thought_level" | "thinking" | "effort" => {
            matches!(
                id.as_str(),
                "thought_level" | "thinking" | "effort" | "reasoning" | "reasoning_effort"
            ) || matches!(
                cat.as_str(),
                "thought_level" | "thinking" | "effort" | "reasoning" | "reasoning_effort"
            )
        }
        _ => id.eq_ignore_ascii_case(kind) || cat.eq_ignore_ascii_case(kind),
    }
}

pub(crate) fn find_config_option<'a>(
    options: &'a [AgentConfigOption],
    requested_id: &str,
) -> Option<&'a AgentConfigOption> {
    if let Some(exact) = options
        .iter()
        .find(|opt| is_config_option_kind(opt, requested_id))
    {
        return Some(exact);
    }
    let needle = requested_id.to_ascii_lowercase();
    options.iter().find(|opt| {
        let id = opt.id.to_ascii_lowercase();
        let cat = opt.category.as_deref().unwrap_or("").to_ascii_lowercase();
        if needle == "thought_level" || needle == "thinking" || needle == "effort" {
            id.contains("thought")
                || id.contains("think")
                || id.contains("effort")
                || cat.contains("thought")
                || cat.contains("think")
                || cat.contains("effort")
        } else {
            id.contains(&needle) || cat.contains(&needle)
        }
    })
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut chars = needle.chars();
    let Some(mut cur) = chars.next() else {
        return true;
    };
    for h in haystack.chars() {
        if h == cur {
            if let Some(next) = chars.next() {
                cur = next;
            } else {
                return true;
            }
        }
    }
    false
}

pub(crate) fn match_config_choice<'a>(
    choices: &'a [AgentConfigChoice],
    query: &str,
) -> Option<&'a AgentConfigChoice> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() || choices.is_empty() {
        return None;
    }

    let mut best: Option<(u8, usize, &'a AgentConfigChoice)> = None;
    for choice in choices {
        let val = choice.value.to_ascii_lowercase();
        let name = choice.name.to_ascii_lowercase();
        let tier = if val == q || name == q {
            Some(0u8)
        } else if val.starts_with(&q) || name.starts_with(&q) {
            Some(1u8)
        } else if val.contains(&q) || name.contains(&q) {
            Some(2u8)
        } else if is_subsequence(&q, &val) || is_subsequence(&q, &name) {
            Some(3u8)
        } else {
            None
        };
        if let Some(t) = tier {
            let len = choice.value.len();
            let replace = match best {
                None => true,
                Some((bt, bl, _)) => t < bt || (t == bt && len < bl),
            };
            if replace {
                best = Some((t, len, choice));
            }
        }
    }
    best.map(|(_, _, c)| c)
}

impl App {
    pub(super) fn cycle_active_thread_mode(&mut self) {
        let active_id = self.thread_store.active_thread_id.clone();
        let Some(opts) = self.thread_store.thread_config_options.get_mut(&active_id) else {
            self.interaction.status_notice =
                Some("Active agent does not expose a 'mode' option".to_string());
            return;
        };
        let Some(opt_idx) = opts
            .iter()
            .position(|opt| is_config_option_kind(opt, "mode"))
        else {
            self.interaction.status_notice =
                Some("Active agent does not expose a 'mode' option".to_string());
            return;
        };
        if opts[opt_idx].options.is_empty() {
            let name = if opts[opt_idx].name.trim().is_empty() {
                opts[opt_idx].id.clone()
            } else {
                opts[opt_idx].name.clone()
            };
            self.interaction.status_notice = Some(format!("No choices available for {name}"));
            return;
        }
        let current_pos = opts[opt_idx]
            .options
            .iter()
            .position(|c| c.value == opts[opt_idx].current_value);
        let next_pos = current_pos
            .map(|i| (i + 1) % opts[opt_idx].options.len())
            .unwrap_or(0);
        let next_choice = opts[opt_idx].options[next_pos].clone();
        let config_id = opts[opt_idx].id.clone();
        opts[opt_idx].current_value = next_choice.value.clone();
        let cloned_opts = opts.clone();
        self.sync_agent_meta_from_config_options(&active_id, &cloned_opts);
        let display = if next_choice.name.trim().is_empty() {
            next_choice.value.clone()
        } else {
            next_choice.name.clone()
        };
        self.interaction.status_notice = Some(format!("Mode: {display}"));
        self.pending_actions.push_back(AppAction::SetAgentConfig {
            thread_id: active_id,
            config_id,
            value: next_choice.value,
            set_default: false,
        });
    }

    pub(crate) fn sync_agent_meta_from_config_options(
        &mut self,
        thread_id: &str,
        options: &[AgentConfigOption],
    ) {
        let entry = self
            .thread_store
            .thread_agent_meta
            .entry(thread_id.to_string())
            .or_default();
        if let Some(model_opt) = find_config_option(options, "model") {
            if !model_opt.current_value.trim().is_empty() {
                entry.0 = Some(model_opt.current_value.clone());
            }
        }
        if let Some(mode_opt) = find_config_option(options, "mode") {
            if !mode_opt.current_value.trim().is_empty() {
                entry.1 = Some(mode_opt.current_value.clone());
            }
        }
        if let Some(effort_opt) = find_config_option(options, "thought_level") {
            if !effort_opt.current_value.trim().is_empty() {
                entry.2 = Some(effort_opt.current_value.clone());
            }
        }
    }

    pub fn open_config_picker_from_options(&mut self, thread_id: &str, config_id: &str) -> bool {
        let Some(opts) = self.thread_store.thread_config_options.get(thread_id) else {
            self.interaction.status_notice = Some(format!("No options exposed for {config_id}"));
            return false;
        };
        let Some(opt) = find_config_option(opts, config_id) else {
            self.interaction.status_notice =
                Some(format!("Option '{config_id}' not exposed by agent"));
            return false;
        };
        if opt.options.is_empty() {
            self.interaction.status_notice = Some(format!("No choices available for {}", opt.name));
            return false;
        }
        let selected_index = opt
            .options
            .iter()
            .position(|c| c.value == opt.current_value)
            .unwrap_or(0);
        let title = if opt.name.trim().is_empty() {
            opt.id.clone()
        } else {
            opt.name.clone()
        };
        let modal = ConfigPickerModal {
            thread_id: thread_id.to_string(),
            config_id: opt.id.clone(),
            title,
            current_value: opt.current_value.clone(),
            options: opt.options.clone(),
            selected_index,
            set_default: false,
        };
        self.prepare_for_modal();
        self.modals.active = Some(OverlayModal::ConfigPicker(modal));
        true
    }

    pub(super) fn confirm_config_picker_selection(&mut self) {
        if let Some(OverlayModal::ConfigPicker(picker)) = self.modals.active.take() {
            if let Some(choice) = picker
                .options
                .get(picker.selected_index)
                .or_else(|| picker.options.first())
            {
                self.pending_actions.push_back(AppAction::SetAgentConfig {
                    thread_id: picker.thread_id,
                    config_id: picker.config_id,
                    value: choice.value.clone(),
                    set_default: picker.set_default,
                });
            }
        }
    }

    pub(super) fn handle_key_config_picker(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_ctrl_alt = !ctrl && !alt;

        match (key.code, shift) {
            (KeyCode::Up, false) | (KeyCode::Char('k' | 'K'), _) if no_ctrl_alt => {
                if let Some(picker) = self.modals.config_picker_mut() {
                    picker.selected_index = picker.selected_index.saturating_sub(1);
                }
            }
            (KeyCode::Char('p' | 'P'), _) if ctrl && !alt => {
                if let Some(picker) = self.modals.config_picker_mut() {
                    picker.selected_index = picker.selected_index.saturating_sub(1);
                }
            }
            (KeyCode::Down, false) | (KeyCode::Char('j' | 'J'), _) if no_ctrl_alt => {
                if let Some(picker) = self.modals.config_picker_mut() {
                    if !picker.options.is_empty() {
                        picker.selected_index =
                            (picker.selected_index + 1).min(picker.options.len() - 1);
                    }
                }
            }
            (KeyCode::Char('n' | 'N'), _) if ctrl && !alt => {
                if let Some(picker) = self.modals.config_picker_mut() {
                    if !picker.options.is_empty() {
                        picker.selected_index =
                            (picker.selected_index + 1).min(picker.options.len() - 1);
                    }
                }
            }
            (KeyCode::PageUp, false) if no_ctrl_alt => {
                if let Some(picker) = self.modals.config_picker_mut() {
                    picker.selected_index = picker.selected_index.saturating_sub(10);
                }
            }
            (KeyCode::PageDown, false) if no_ctrl_alt => {
                if let Some(picker) = self.modals.config_picker_mut() {
                    if !picker.options.is_empty() {
                        picker.selected_index =
                            (picker.selected_index + 10).min(picker.options.len() - 1);
                    }
                }
            }
            (KeyCode::Home, _) if no_ctrl_alt => {
                if let Some(picker) = self.modals.config_picker_mut() {
                    picker.selected_index = 0;
                }
            }
            (KeyCode::End, _) if no_ctrl_alt => {
                if let Some(picker) = self.modals.config_picker_mut() {
                    if !picker.options.is_empty() {
                        picker.selected_index = picker.options.len() - 1;
                    }
                }
            }
            (KeyCode::Tab | KeyCode::BackTab | KeyCode::Char('d' | 'D'), _) if no_ctrl_alt => {
                if let Some(picker) = self.modals.config_picker_mut() {
                    picker.set_default = !picker.set_default;
                }
            }
            (KeyCode::Enter, _) if no_ctrl_alt => {
                self.confirm_config_picker_selection();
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

    pub fn begin_inline_rename(&mut self) {
        if self.guard_virtual_subagent_mutation() {
            return;
        }
        let from_grein_tree = self.interaction.focused_pane == FocusedPane::Tree
            && self.worktree_panel.sidebar_view == SidebarView::Grein;
        let target_id = if from_grein_tree {
            self.selected_tree_thread_info().0
        } else {
            self.thread_store.active_thread_id.clone()
        };
        if target_id.is_empty() {
            return;
        }
        let existing_custom = self
            .thread_store
            .threads
            .iter()
            .find(|t| t.id == target_id)
            .and_then(|t| normalize_custom_name(t.custom_name.as_deref()))
            .or_else(|| {
                self.thread_store
                    .thread_meta
                    .get(&target_id)
                    .and_then(|m| normalize_custom_name(m.custom_name.as_deref()))
            })
            .unwrap_or_default();
        if self.modals.is_palette_active() {
            self.modals.active = None;
        }
        if self.interaction.rename_prompt.is_none() {
            self.interaction.rename_previous_focus = Some(self.interaction.focused_pane);
        }
        self.worktree_panel.worktree_filter_active = false;
        self.worktree_panel.sidebar_view = SidebarView::Grein;
        self.ui_prefs.sidebar_hidden = false;
        self.interaction.focused_pane = FocusedPane::Tree;
        if !from_grein_tree {
            self.select_active_thread_in_tree();
        }
        self.interaction.rename_prompt = Some(RenamePromptState {
            thread_id: target_id,
            cursor: existing_custom.len(),
            buffer: existing_custom,
        });
        self.sync_focus_out();
    }

    pub fn apply_preferences(&mut self, prefs: &UserPreferencesSnapshot) {
        let preset = ThemePalette::resolve_preset(prefs.theme.as_deref(), &prefs.theme_overrides);
        self.ui_prefs.theme_preset = preset;
        self.ui_prefs.theme_overrides = prefs.theme_overrides.clone();
        self.ui_prefs.theme_palette =
            ThemePalette::from_prefs(prefs.theme.as_deref(), &prefs.theme_overrides);
        self.ui_prefs.tool_approval_policy =
            grein_core::prefs::normalize_tool_approval_policy_lossy(&prefs.tool_approval_policy)
                .to_string();
        if let Some(raw_profile) = prefs.ui.get("keymap_profile") {
            let trimmed = raw_profile.trim();
            self.ui_prefs.keymap_profile = if trimmed.eq_ignore_ascii_case("macos") {
                Some("macos".to_string())
            } else if trimmed.eq_ignore_ascii_case("linux") {
                Some("linux".to_string())
            } else {
                None
            };
        }
        let default_preset =
            resolve_provider(self.ui_prefs.keymap_profile.as_deref()).preset_kind();
        self.ui_prefs.keymap = Keymap::from_prefs_with_default(&prefs.keybindings, default_preset);
        if let Some(val) = prefs.ui.get("bang_interactive_shell") {
            match val.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" => self.ui_prefs.bang_interactive_shell = true,
                "false" | "0" | "no" | "off" => self.ui_prefs.bang_interactive_shell = false,
                _ => {}
            }
        }
        if let Some(val) = prefs.ui.get("mouse_capture") {
            match val.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" => self.ui_prefs.mouse_capture = true,
                "false" | "0" | "no" | "off" => self.ui_prefs.mouse_capture = false,
                _ => {}
            }
        }
        if let Some(val) = prefs.ui.get("desktop_notifications") {
            match val.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" => self.dopamine.desktop_notifications = true,
                "false" | "0" | "no" | "off" => self.dopamine.desktop_notifications = false,
                _ => {}
            }
        }
        self.ui_prefs.sidebar_layout.apply_ui_prefs(&prefs.ui);
        self.ui_prefs.apply_stream_style_ui_prefs(&prefs.ui);
        self.sync_stage_views_from_ui_prefs(&prefs.ui);
        if let Some(val) = prefs.ui.get("composer_autocomplete") {
            match val.trim().to_ascii_lowercase().as_str() {
                "off" | "false" | "0" | "no" => {
                    self.composer.composer_autocomplete_enabled = false;
                    self.composer.composer_completion = None;
                }
                "on" | "true" | "1" | "yes" => {
                    self.composer.composer_autocomplete_enabled = true;
                }
                _ => {}
            }
        }
        if let Some(def_provider) = prefs
            .ui
            .get("default_agent_provider")
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.ui_prefs.default_agent_provider = Some(def_provider.to_string());
            if self
                .ui_prefs
                .agent_providers
                .iter()
                .any(|p| p.id == def_provider && p.available)
            {
                for p in &mut self.ui_prefs.agent_providers {
                    p.is_default = p.id == def_provider;
                }
            }
        }
        if !prefs.profiles.is_empty() {
            self.set_profiles(prefs.profiles.clone());
        }
        if let Some(def_profile) = prefs
            .default_profile
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.ui_prefs.default_profile = def_profile.to_ascii_lowercase();
            for p in &mut self.ui_prefs.profiles {
                p.is_default = p.name.eq_ignore_ascii_case(&self.ui_prefs.default_profile);
            }
        }
        self.maybe_queue_terminal_resize();
    }

    pub fn open_theme_picker(&mut self) {
        self.open_theme_picker_on_tab(SettingsModalTab::Themes);
    }

    pub fn preview_theme_at(&mut self, idx: usize) {
        let presets = ThemePreset::all();
        if presets.is_empty() {
            return;
        }
        let clamped = idx.min(presets.len() - 1);
        if let Some(picker) = self.modals.settings_mut() {
            picker.selected_idx = clamped;
        }
        let preset = presets[clamped];
        self.ui_prefs.theme_preset = preset;
        self.ui_prefs.theme_palette =
            ThemePalette::from_prefs(Some(preset.as_str()), &self.ui_prefs.theme_overrides);
    }

    pub fn apply_theme_by_name(&mut self, name: &str) {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            self.open_theme_picker();
            return;
        }
        let Some(preset) = ThemePreset::from_str(trimmed) else {
            let names: Vec<&str> = ThemePreset::all().iter().map(ThemePreset::as_str).collect();
            self.interaction.status_notice = Some(format!(
                "Unknown theme '{trimmed}'. Available: {}",
                names.join(", ")
            ));
            return;
        };
        let cleared_tokens: Vec<String> = self.ui_prefs.theme_overrides.keys().cloned().collect();
        self.ui_prefs.theme_preset = preset;
        self.ui_prefs.theme_overrides.clear();
        self.ui_prefs.theme_palette = ThemePalette::from_preset(preset);
        self.pending_actions
            .push_back(AppAction::SaveThemePreference {
                theme: preset.as_str().to_string(),
            });
        for token in cleared_tokens {
            self.pending_actions
                .push_back(AppAction::SaveThemeColorOverride { token, value: None });
        }
        self.interaction.status_notice = Some(format!("Theme: {}", preset.display_name()));
    }

    pub(super) fn handle_key_theme_picker(&mut self, key: KeyEvent) {
        self.handle_key_settings_modal(key);
    }

    pub(super) fn handle_key_rename_prompt(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let Some(ref mut prompt) = self.interaction.rename_prompt else {
            return;
        };
        match (key.code, ctrl, alt) {
            (KeyCode::Esc, false, false) | (KeyCode::Char('c' | 'C'), true, false) => {
                self.interaction.rename_prompt = None;
                if let Some(prev) = self.interaction.rename_previous_focus.take() {
                    self.interaction.focused_pane = prev;
                }
                self.interaction.status_notice = Some("Rename cancelled".to_string());
            }
            (KeyCode::Enter, false, false) => {
                let Some(prompt) = self.interaction.rename_prompt.take() else {
                    return;
                };
                if let Some(prev) = self.interaction.rename_previous_focus.take() {
                    self.interaction.focused_pane = prev;
                }
                let new_title = prompt.buffer.trim().to_string();
                self.interaction.status_notice = None;
                self.pending_actions.push_back(AppAction::RenameThread {
                    thread_id: prompt.thread_id,
                    title: new_title,
                });
            }
            _ if is_paste_key(key) => {
                self.paste_from_clipboard();
            }
            _ => {
                let _ =
                    crate::ui::apply_edit_key_to(&mut prompt.buffer, &mut prompt.cursor, key, true);
            }
        }
    }
}
