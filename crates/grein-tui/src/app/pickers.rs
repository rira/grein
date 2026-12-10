use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::engine_port::{AgentConfigChoice, AgentConfigOption, UserPreferencesSnapshot};
use crate::keymap::{resolve_provider, Keymap};
use crate::theme::{SettingsModalTab, ThemePalette, ThemePreset};

use super::editing::{clamp_char_boundary, is_altgr_char, is_paste_key, prev_word_boundary};
use super::threads::normalize_custom_name;
use super::types::{App, AppAction, ConfigPickerModal, FocusedPane, RenamePromptState, SidebarView};

pub(crate) fn is_config_option_kind(opt: &AgentConfigOption, kind: &str) -> bool {
    let id = opt.id.to_ascii_lowercase();
    let cat = opt.category.as_deref().unwrap_or("").to_ascii_lowercase();
    match kind {
        "model" => id == "model" || cat == "model",
        "mode" => id == "mode" || cat == "mode",
        "thought_level" | "thinking" | "effort" => matches!(
            id.as_str(),
            "thought_level" | "thinking" | "effort" | "reasoning" | "reasoning_effort"
        ) || matches!(
            cat.as_str(),
            "thought_level" | "thinking" | "effort" | "reasoning" | "reasoning_effort"
        ),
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
        let active_id = self.active_thread_id.clone();
        let Some(opts) = self.thread_config_options.get_mut(&active_id) else {
            self.status_notice = Some("Active agent does not expose a 'mode' option".to_string());
            return;
        };
        let Some(opt_idx) = opts.iter().position(|opt| is_config_option_kind(opt, "mode")) else {
            self.status_notice = Some("Active agent does not expose a 'mode' option".to_string());
            return;
        };
        if opts[opt_idx].options.is_empty() {
            let name = if opts[opt_idx].name.trim().is_empty() {
                opts[opt_idx].id.clone()
            } else {
                opts[opt_idx].name.clone()
            };
            self.status_notice = Some(format!("No choices available for {name}"));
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
        self.status_notice = Some(format!("Mode: {display}"));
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
        let Some(opts) = self.thread_config_options.get(thread_id) else {
            self.status_notice = Some(format!("No options exposed for {config_id}"));
            return false;
        };
        let Some(opt) = find_config_option(opts, config_id) else {
            self.status_notice = Some(format!("Option '{config_id}' not exposed by agent"));
            return false;
        };
        if opt.options.is_empty() {
            self.status_notice = Some(format!("No choices available for {}", opt.name));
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
        self.config_picker = Some(modal);
        true
    }

    pub(super) fn handle_key_config_picker(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_ctrl_alt = !ctrl && !alt;

        match (key.code, shift) {
            (KeyCode::Up, false) | (KeyCode::Char('k' | 'K'), _) if no_ctrl_alt => {
                if let Some(ref mut picker) = self.config_picker {
                    picker.selected_index = picker.selected_index.saturating_sub(1);
                }
            }
            (KeyCode::Down, false) | (KeyCode::Char('j' | 'J'), _) if no_ctrl_alt => {
                if let Some(ref mut picker) = self.config_picker {
                    if !picker.options.is_empty() {
                        picker.selected_index =
                            (picker.selected_index + 1).min(picker.options.len() - 1);
                    }
                }
            }
            (KeyCode::Tab | KeyCode::BackTab | KeyCode::Char('d' | 'D'), _) if no_ctrl_alt => {
                if let Some(ref mut picker) = self.config_picker {
                    picker.set_default = !picker.set_default;
                }
            }
            (KeyCode::Enter, _) if no_ctrl_alt => {
                if let Some(picker) = self.config_picker.take() {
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
            (KeyCode::Esc | KeyCode::Char('q' | 'Q'), _) if no_ctrl_alt => {
                self.config_picker = None;
            }
            (KeyCode::Char('c' | 'C'), _) if ctrl && !alt => {
                self.config_picker = None;
            }
            _ => {}
        }
    }

    pub fn begin_inline_rename(&mut self) {
        let from_grein_tree =
            self.focused_pane == FocusedPane::Tree && self.sidebar_view == SidebarView::Grein;
        let target_id = if from_grein_tree {
            self.selected_tree_thread_info().0
        } else {
            self.active_thread_id.clone()
        };
        if target_id.is_empty() {
            return;
        }
        let existing_custom = self
            .threads
            .iter()
            .find(|t| t.id == target_id)
            .and_then(|t| normalize_custom_name(t.custom_name.as_deref()))
            .or_else(|| {
                self.thread_meta
                    .get(&target_id)
                    .and_then(|m| normalize_custom_name(m.custom_name.as_deref()))
            })
            .unwrap_or_default();
        self.palette_active = false;
        self.worktree_filter_active = false;
        self.sidebar_view = SidebarView::Grein;
        self.sidebar_hidden = false;
        self.focused_pane = FocusedPane::Tree;
        if !from_grein_tree {
            self.select_active_thread_in_tree();
        }
        self.rename_prompt = Some(RenamePromptState {
            thread_id: target_id,
            cursor: existing_custom.len(),
            buffer: existing_custom,
        });
        self.sync_focus_out();
    }

    pub fn apply_preferences(&mut self, prefs: &UserPreferencesSnapshot) {
        let preset = ThemePalette::resolve_preset(prefs.theme.as_deref(), &prefs.theme_overrides);
        self.theme_preset = preset;
        self.theme_overrides = prefs.theme_overrides.clone();
        self.theme_palette =
            ThemePalette::from_prefs(prefs.theme.as_deref(), &prefs.theme_overrides);
        self.tool_approval_policy =
            grein_core::prefs::normalize_tool_approval_policy_lossy(&prefs.tool_approval_policy)
                .to_string();
        if let Some(raw_profile) = prefs.ui.get("keymap_profile") {
            let trimmed = raw_profile.trim();
            self.keymap_profile = if trimmed.eq_ignore_ascii_case("macos") {
                Some("macos".to_string())
            } else if trimmed.eq_ignore_ascii_case("linux") {
                Some("linux".to_string())
            } else {
                None
            };
        }
        let default_preset = resolve_provider(self.keymap_profile.as_deref()).preset_kind();
        self.keymap = Keymap::from_prefs_with_default(&prefs.keybindings, default_preset);
        if let Some(val) = prefs.ui.get("bang_interactive_shell") {
            match val.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" => self.bang_interactive_shell = true,
                "false" | "0" | "no" | "off" => self.bang_interactive_shell = false,
                _ => {}
            }
        }
        if let Some(val) = prefs.ui.get("mouse_capture") {
            match val.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" => self.mouse_capture = true,
                "false" | "0" | "no" | "off" => self.mouse_capture = false,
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
        self.sidebar_layout.apply_ui_prefs(&prefs.ui);
        if let Some(val) = prefs.ui.get("composer_autocomplete") {
            match val.trim().to_ascii_lowercase().as_str() {
                "off" | "false" | "0" | "no" => {
                    self.composer_autocomplete_enabled = false;
                    self.composer_completion = None;
                }
                "on" | "true" | "1" | "yes" => {
                    self.composer_autocomplete_enabled = true;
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
            self.default_agent_provider = Some(def_provider.to_string());
            if self
                .agent_providers
                .iter()
                .any(|p| p.id == def_provider && p.available)
            {
                for p in &mut self.agent_providers {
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
            self.default_profile = def_profile.to_ascii_lowercase();
            for p in &mut self.profiles {
                p.is_default = p.name.eq_ignore_ascii_case(&self.default_profile);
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
        if let Some(ref mut picker) = self.theme_picker {
            picker.selected_idx = clamped;
        }
        let preset = presets[clamped];
        self.theme_preset = preset;
        self.theme_palette =
            ThemePalette::from_prefs(Some(preset.as_str()), &self.theme_overrides);
    }

    pub fn apply_theme_by_name(&mut self, name: &str) {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            self.open_theme_picker();
            return;
        }
        let Some(preset) = ThemePreset::from_str(trimmed) else {
            let names: Vec<&str> = ThemePreset::all().iter().map(ThemePreset::as_str).collect();
            self.status_notice = Some(format!(
                "Unknown theme '{trimmed}'. Available: {}",
                names.join(", ")
            ));
            return;
        };
        let cleared_tokens: Vec<String> = self.theme_overrides.keys().cloned().collect();
        self.theme_preset = preset;
        self.theme_overrides.clear();
        self.theme_palette = ThemePalette::from_preset(preset);
        self.pending_actions
            .push_back(AppAction::SaveThemePreference {
                theme: preset.as_str().to_string(),
            });
        for token in cleared_tokens {
            self.pending_actions
                .push_back(AppAction::SaveThemeColorOverride { token, value: None });
        }
        self.status_notice = Some(format!("Theme: {}", preset.display_name()));
    }

    pub(super) fn handle_key_theme_picker(&mut self, key: KeyEvent) {
        self.handle_key_settings_modal(key);
    }

    pub(super) fn handle_key_rename_prompt(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let Some(ref mut prompt) = self.rename_prompt else {
            return;
        };
        let pos = clamp_char_boundary(&prompt.buffer, prompt.cursor);
        match (key.code, ctrl, alt) {
            (KeyCode::Esc, false, false) | (KeyCode::Char('c' | 'C'), true, false) => {
                self.rename_prompt = None;
                self.status_notice = Some("Rename cancelled".to_string());
            }
            (KeyCode::Enter, false, false) => {
                let Some(prompt) = self.rename_prompt.take() else {
                    return;
                };
                let new_title = prompt.buffer.trim().to_string();
                self.status_notice = None;
                self.pending_actions.push_back(AppAction::RenameThread {
                    thread_id: prompt.thread_id,
                    title: new_title,
                });
            }
            (KeyCode::Char('a' | 'A'), true, false) | (KeyCode::Home, false, false) => {
                prompt.cursor = 0;
            }
            (KeyCode::Char('e' | 'E'), true, false) | (KeyCode::End, false, false) => {
                prompt.cursor = prompt.buffer.len();
            }
            (KeyCode::Char('u' | 'U'), true, false) => {
                prompt.buffer.drain(..pos);
                prompt.cursor = 0;
            }
            (KeyCode::Char('w' | 'W'), true, false) => {
                let start = prev_word_boundary(&prompt.buffer, pos);
                prompt.buffer.drain(start..pos);
                prompt.cursor = start;
            }
            (KeyCode::Left, false, false) if !shift && pos > 0 => {
                if let Some((idx, _)) = prompt.buffer[..pos].char_indices().next_back() {
                    prompt.cursor = idx;
                }
            }
            (KeyCode::Right, false, false) if !shift && pos < prompt.buffer.len() => {
                if let Some(ch) = prompt.buffer[pos..].chars().next() {
                    prompt.cursor = pos + ch.len_utf8();
                }
            }
            (KeyCode::Backspace, false, false) if pos > 0 => {
                if let Some((idx, _)) = prompt.buffer[..pos].char_indices().next_back() {
                    prompt.buffer.remove(idx);
                    prompt.cursor = idx;
                }
            }
            (KeyCode::Delete, false, false) if pos < prompt.buffer.len() => {
                prompt.buffer.remove(pos);
                prompt.cursor = pos;
            }
            _ if is_paste_key(key) => {
                self.paste_from_clipboard();
            }
            (KeyCode::Char(c), _, _) if is_altgr_char(c, ctrl, alt) => {
                prompt.buffer.insert(pos, c);
                prompt.cursor = pos + c.len_utf8();
            }
            _ => {}
        }
    }

    pub(super) fn handle_key_modals(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_ctrl_alt = !ctrl && !alt;

        if self.pending_permission.is_some() {
            self.pending_g_prefix = false;
            self.handle_key_permission_modal(key);
            self.sync_focus_out();
            return true;
        }

        if self.pending_profile_enter.is_some() {
            self.pending_g_prefix = false;
            self.handle_key_profile_enter_confirm(key);
            self.sync_focus_out();
            return true;
        }

        if let Some(pending) = self.pending_worktree_delete.clone() {
            self.pending_g_prefix = false;
            match key.code {
                KeyCode::Char('y' | 'Y') if no_ctrl_alt => {
                    self.pending_worktree_delete = None;
                    self.status_notice = Some(format!("Deleting worktree {}...", pending.label));
                    self.pending_actions.push_back(AppAction::RemoveWorktree {
                        path: pending.path,
                        force: pending.force,
                    });
                }
                KeyCode::Char('n' | 'N') | KeyCode::Esc if no_ctrl_alt => {
                    self.pending_worktree_delete = None;
                    self.status_notice = Some("Delete worktree cancelled".to_string());
                }
                KeyCode::Char('c' | 'C') if ctrl && !alt => {
                    self.pending_worktree_delete = None;
                    self.status_notice = Some("Delete worktree cancelled".to_string());
                }
                _ => {}
            }
            self.sync_focus_out();
            return true;
        }

        if let Some(pending) = self.pending_thread_delete.clone() {
            self.pending_g_prefix = false;
            match key.code {
                KeyCode::Char('y' | 'Y') if no_ctrl_alt => {
                    self.pending_thread_delete = None;
                    self.request_delete_thread(pending.thread_id);
                }
                KeyCode::Char('n' | 'N') | KeyCode::Esc if no_ctrl_alt => {
                    self.pending_thread_delete = None;
                    self.status_notice = Some("Delete cancelled".to_string());
                }
                KeyCode::Char('c' | 'C') if ctrl && !alt => {
                    self.pending_thread_delete = None;
                    self.status_notice = Some("Delete cancelled".to_string());
                }
                _ => {}
            }
            self.sync_focus_out();
            return true;
        }

        if self.pending_quit_confirm.is_some() {
            self.pending_g_prefix = false;
            match key.code {
                KeyCode::Char('y' | 'Y') if no_ctrl_alt => {
                    self.pending_quit_confirm = None;
                    self.should_quit = true;
                }
                KeyCode::Char('n' | 'N') | KeyCode::Esc if no_ctrl_alt => {
                    self.pending_quit_confirm = None;
                    self.status_notice = Some("Quit cancelled".to_string());
                }
                KeyCode::Char('c' | 'C') if ctrl && !alt => {
                    self.pending_quit_confirm = None;
                    self.status_notice = Some("Quit cancelled".to_string());
                }
                _ => {}
            }
            self.sync_focus_out();
            return true;
        }

        if self.palette_active {
            self.pending_g_prefix = false;
            self.handle_key_palette(key);
            self.sync_focus_out();
            return true;
        }

        if self.theme_picker.is_some() {
            self.pending_g_prefix = false;
            self.handle_key_theme_picker(key);
            self.sync_focus_out();
            return true;
        }

        if self.agent_picker.is_some() {
            self.pending_g_prefix = false;
            self.handle_key_agent_picker(key);
            self.sync_focus_out();
            return true;
        }

        if self.profile_picker.is_some() {
            self.pending_g_prefix = false;
            self.handle_key_profile_picker(key);
            self.sync_focus_out();
            return true;
        }

        if self.config_picker.is_some() {
            self.pending_g_prefix = false;
            self.handle_key_config_picker(key);
            self.sync_focus_out();
            return true;
        }

        if self.session_picker.is_some() {
            self.pending_g_prefix = false;
            self.handle_key_session_picker(key);
            self.sync_focus_out();
            return true;
        }

        if self.quick_switcher.is_some() {
            self.pending_g_prefix = false;
            self.handle_key_quick_switcher(key);
            self.sync_focus_out();
            return true;
        }

        if self.pin_slot_picker.is_some() {
            self.pending_g_prefix = false;
            self.handle_key_pin_slot_picker(key);
            self.sync_focus_out();
            return true;
        }

        if self.show_help_modal {
            self.pending_g_prefix = false;
            let clamp_help = |app: &App, val: u16| -> u16 {
                if app.last_frame_area.is_some() {
                    val.min(app.help_max_scroll)
                } else {
                    val
                }
            };
            if self.help_filter_active {
                match (key.code, ctrl, alt) {
                    (KeyCode::Esc, false, false) | (KeyCode::Char('c' | 'C'), true, false) => {
                        self.help_filter_active = false;
                        self.help_filter_query.clear();
                        self.help_scroll_offset = 0;
                    }
                    (KeyCode::Enter, false, false) => {
                        self.help_filter_active = false;
                    }
                    (KeyCode::Backspace, false, false) => {
                        self.help_filter_query.pop();
                        self.help_scroll_offset = 0;
                    }
                    (KeyCode::Char('u' | 'U'), true, false) => {
                        self.help_filter_query.clear();
                        self.help_scroll_offset = 0;
                    }
                    (KeyCode::Char('w' | 'W'), true, false) => {
                        let trimmed_len = self.help_filter_query.trim_end().len();
                        self.help_filter_query.truncate(trimmed_len);
                        let start = prev_word_boundary(
                            &self.help_filter_query,
                            self.help_filter_query.len(),
                        );
                        self.help_filter_query.truncate(start);
                        self.help_scroll_offset = 0;
                    }
                    (KeyCode::Up, false, false) | (KeyCode::Char('p' | 'P'), true, false)
                        if !shift || key.code != KeyCode::Up =>
                    {
                        self.help_scroll_offset = self.help_scroll_offset.saturating_sub(1);
                    }
                    (KeyCode::Down, false, false) | (KeyCode::Char('n' | 'N'), true, false)
                        if !shift || key.code != KeyCode::Down =>
                    {
                        self.help_scroll_offset =
                            clamp_help(self, self.help_scroll_offset.saturating_add(1));
                    }
                    (KeyCode::PageUp, false, false) => {
                        self.help_scroll_offset = self.help_scroll_offset.saturating_sub(10);
                    }
                    (KeyCode::PageDown, false, false) => {
                        self.help_scroll_offset =
                            clamp_help(self, self.help_scroll_offset.saturating_add(10));
                    }
                    (KeyCode::Home, false, false) => {
                        self.help_scroll_offset = 0;
                    }
                    (KeyCode::End, false, false) => {
                        self.help_scroll_offset = self.help_max_scroll;
                    }
                    _ if is_paste_key(key) => {
                        self.paste_from_clipboard();
                    }
                    (KeyCode::Char(c), _, _) if is_altgr_char(c, ctrl, alt) => {
                        self.help_filter_query.push(c);
                        self.help_scroll_offset = 0;
                    }
                    _ => {}
                }
            } else {
                match (key.code, shift) {
                    (KeyCode::Char('/'), _) if no_ctrl_alt => {
                        self.help_filter_active = true;
                    }
                    (KeyCode::Esc, _) if no_ctrl_alt => {
                        if !self.help_filter_query.is_empty() {
                            self.help_filter_query.clear();
                            self.help_scroll_offset = 0;
                        } else {
                            self.show_help_modal = false;
                            self.help_scroll_offset = 0;
                            self.help_filter_active = false;
                        }
                    }
                    (KeyCode::Enter | KeyCode::Char('q' | 'Q' | '?'), _) if no_ctrl_alt => {
                        self.show_help_modal = false;
                        self.help_scroll_offset = 0;
                        self.help_filter_active = false;
                        self.help_filter_query.clear();
                    }
                    (KeyCode::Char('c' | 'C'), _) if ctrl && !alt => {
                        self.show_help_modal = false;
                        self.help_scroll_offset = 0;
                        self.help_filter_active = false;
                        self.help_filter_query.clear();
                    }
                    (KeyCode::Down, false) | (KeyCode::Char('j' | 'J'), _) if no_ctrl_alt => {
                        self.help_scroll_offset =
                            clamp_help(self, self.help_scroll_offset.saturating_add(1));
                    }
                    (KeyCode::Up, false) | (KeyCode::Char('k' | 'K'), _) if no_ctrl_alt => {
                        self.help_scroll_offset = self.help_scroll_offset.saturating_sub(1);
                    }
                    (KeyCode::PageDown, _) if no_ctrl_alt => {
                        self.help_scroll_offset =
                            clamp_help(self, self.help_scroll_offset.saturating_add(10));
                    }
                    (KeyCode::Char('d' | 'D'), _) if ctrl && !alt => {
                        self.help_scroll_offset =
                            clamp_help(self, self.help_scroll_offset.saturating_add(10));
                    }
                    (KeyCode::Char('f' | 'F'), _) if ctrl && !alt => {
                        self.help_scroll_offset =
                            clamp_help(self, self.help_scroll_offset.saturating_add(20));
                    }
                    (KeyCode::PageUp, _) if no_ctrl_alt => {
                        self.help_scroll_offset = self.help_scroll_offset.saturating_sub(10);
                    }
                    (KeyCode::Char('u' | 'U'), _) if ctrl && !alt => {
                        self.help_scroll_offset = self.help_scroll_offset.saturating_sub(10);
                    }
                    (KeyCode::Char('b' | 'B'), _) if ctrl && !alt => {
                        self.help_scroll_offset = self.help_scroll_offset.saturating_sub(20);
                    }
                    (KeyCode::Home | KeyCode::Char('g'), _) if no_ctrl_alt => {
                        self.help_scroll_offset = 0;
                    }
                    (KeyCode::End | KeyCode::Char('G'), _) if no_ctrl_alt => {
                        self.help_scroll_offset = self.help_max_scroll;
                    }
                    _ => {}
                }
            }
            self.sync_focus_out();
            return true;
        }

        false
    }
}
