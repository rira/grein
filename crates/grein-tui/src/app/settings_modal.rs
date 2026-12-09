use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::keymap::resolve_provider;
use crate::theme::{
    color_swatches, ordered_color_fields, SettingsModalTab, ThemePalette, ThemePickerModal,
    ThemePreset,
};

use super::editing::{is_altgr_char, is_paste_key};
use super::types::{App, AppAction, SidebarMode};

type ChromeToggleRow = (
    &'static str,
    &'static str,
    fn(&grein_core::ChromeVisibilityPrefs) -> bool,
    fn(&mut grein_core::ChromeVisibilityPrefs) -> &mut bool,
);

const CHROME_TOGGLE_ROWS: &[ChromeToggleRow] = &[
    ("Compact hints", "footer", |p| p.compact_hints, |p| &mut p.compact_hints),
    ("Git branch", "footer", |p| p.show_git_branch, |p| &mut p.show_git_branch),
    ("Provider", "footer", |p| p.show_provider, |p| &mut p.show_provider),
    ("Mode", "footer", |p| p.show_mode, |p| &mut p.show_mode),
    ("Model", "footer", |p| p.show_model, |p| &mut p.show_model),
    ("Effort", "footer", |p| p.show_effort, |p| &mut p.show_effort),
    ("Context usage", "footer", |p| p.show_context_usage, |p| &mut p.show_context_usage),
    ("Subagents", "footer", |p| p.show_subagents, |p| &mut p.show_subagents),
    ("Hide 0 subagents", "footer", |p| p.hide_zero_subagents, |p| &mut p.hide_zero_subagents),
    ("Project / repo", "header", |p| p.header_show_project, |p| &mut p.header_show_project),
    ("Git branch", "header", |p| p.header_show_branch, |p| &mut p.header_show_branch),
    ("Model / mode", "header", |p| p.header_show_model_mode, |p| &mut p.header_show_model_mode),
    ("Turn completion receipt", "transcript", |p| p.show_turn_receipts, |p| &mut p.show_turn_receipts),
];

fn checkbox_value(checked: bool, tag: &str) -> String {
    let mark = if checked { "[x]" } else { "[ ]" };
    if tag.is_empty() {
        mark.to_string()
    } else {
        format!("{mark}:{tag}")
    }
}

fn keymap_profile_label(profile: Option<&str>) -> String {
    match profile.map(str::trim) {
        Some(p) if p.eq_ignore_ascii_case("macos") => "macOS".to_string(),
        Some(p) if p.eq_ignore_ascii_case("linux") => "Linux".to_string(),
        _ => format!("Auto ({})", resolve_provider(None).display_name()),
    }
}

fn tool_approval_policy_label(policy: &str) -> &'static str {
    match grein_core::prefs::normalize_tool_approval_policy_lossy(policy) {
        "ask" => "Ask always",
        "auto" => "Auto-approve all",
        _ => "Safe defaults",
    }
}

pub(crate) fn settings_modal_rows(app: &App) -> Vec<(&'static str, String)> {
    let mut rows = vec![
        (
            "Composer autocomplete",
            if app.composer_autocomplete_enabled {
                "on"
            } else {
                "off"
            }
            .to_string(),
        ),
        (
            "Sidebar width mode",
            match app.sidebar_layout.mode {
                SidebarMode::Dynamic => format!(
                    "dynamic ({}%..{}%)",
                    app.sidebar_layout.min_pct, app.sidebar_layout.max_pct
                ),
                SidebarMode::Fixed => match app.sidebar_layout.fixed_pct {
                    Some(pct) => format!("fixed ({pct}%)"),
                    None => format!("fixed ({} cols)", app.sidebar_layout.fixed_cols),
                },
            },
        ),
        (
            "Sidebar overflow marquee",
            if app.sidebar_layout.overflow {
                "on"
            } else {
                "off"
            }
            .to_string(),
        ),
        (
            "Keymap profile",
            keymap_profile_label(app.keymap_profile.as_deref()),
        ),
        (
            "Interactive shell for ! commands",
            checkbox_value(app.bang_interactive_shell, ""),
        ),
    ];

    if let Some(&(label, tag, getter, _)) = CHROME_TOGGLE_ROWS.first() {
        rows.push((label, checkbox_value(getter(&app.chrome_visibility), tag)));
    }
    rows.push((
        "Desktop notifications",
        checkbox_value(app.dopamine.desktop_notifications, ""),
    ));
    rows.push((
        "Mouse capture",
        checkbox_value(app.mouse_capture, ""),
    ));
    for &(label, tag, getter, _) in CHROME_TOGGLE_ROWS.iter().skip(1) {
        rows.push((label, checkbox_value(getter(&app.chrome_visibility), tag)));
    }

    rows.push((
        "Tool approvals",
        tool_approval_policy_label(&app.tool_approval_policy).to_string(),
    ));

    if app.agent_providers.len() > 1 {
        let current = app
            .agent_providers
            .iter()
            .find(|p| {
                app.default_agent_provider
                    .as_deref()
                    .is_some_and(|id| p.id == id)
            })
            .or_else(|| app.agent_providers.iter().find(|p| p.is_default))
            .map(|p| p.display_name.clone())
            .or_else(|| app.default_agent_provider.clone())
            .unwrap_or_else(|| "none".to_string());
        rows.push(("Default agent provider", current));
    }

    if app.profiles.len() > 1 {
        let current = app
            .profiles
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(&app.default_profile) || p.is_default)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| app.default_profile.clone());
        rows.push(("Default profile", current));
    }

    rows
}

impl App {
    pub fn open_theme_picker_on_tab(&mut self, tab: SettingsModalTab) {
        self.prepare_for_modal();
        let mut modal = ThemePickerModal::new(self.theme_preset, self.theme_overrides.clone());
        modal.active_tab = tab;
        self.settings_modal_hit_map = None;
        self.theme_picker = Some(modal);
    }

    pub(crate) fn recompute_theme_palette(&mut self) {
        self.theme_palette =
            ThemePalette::from_prefs(Some(self.theme_preset.as_str()), &self.theme_overrides);
    }

    pub(crate) fn switch_settings_modal_tab(&mut self, tab: SettingsModalTab) {
        let mut reverted = false;
        if let Some(ref mut picker) = self.theme_picker {
            let old_tab = picker.active_tab;
            if old_tab == SettingsModalTab::Themes && tab != SettingsModalTab::Themes {
                self.theme_preset = picker.original_preset;
                self.theme_overrides = picker.original_overrides.clone();
                picker.selected_idx = ThemePreset::all()
                    .iter()
                    .position(|&p| p == picker.original_preset)
                    .unwrap_or(0);
                reverted = true;
            }
            picker.active_tab = tab;
            picker.color_input = None;
            picker.color_error = None;
        }
        if reverted {
            self.recompute_theme_palette();
        }
    }

    pub(crate) fn confirm_selected_theme(&mut self) {
        if let Some(picker) = self.theme_picker.take() {
            self.settings_modal_hit_map = None;
            let preset = ThemePreset::all()
                .get(picker.selected_idx)
                .copied()
                .unwrap_or(ThemePreset::TokyoNight);
            self.theme_preset = preset;
            if preset == picker.original_preset {
                self.recompute_theme_palette();
            } else {
                let cleared_tokens: Vec<String> = self.theme_overrides.keys().cloned().collect();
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
            }
            self.status_notice = Some(format!("Theme: {}", preset.display_name()));
        }
    }

    pub(crate) fn close_settings_modal_reverting(&mut self) {
        if let Some(picker) = self.theme_picker.take() {
            self.settings_modal_hit_map = None;
            let had_uncommitted_preview = self.theme_preset != picker.original_preset;
            self.theme_preset = picker.original_preset;
            self.theme_overrides = picker.original_overrides;
            self.recompute_theme_palette();
            if had_uncommitted_preview {
                self.status_notice = Some("Theme preview cancelled".to_string());
            }
        }
    }

    pub(crate) fn step_settings_modal_selection(&mut self, up: bool) {
        if self
            .theme_picker
            .as_ref()
            .is_some_and(|p| p.color_input.is_some())
        {
            return;
        }
        let Some(active_tab) = self.theme_picker.as_ref().map(|p| p.active_tab) else {
            return;
        };
        match active_tab {
            SettingsModalTab::Themes => {
                let count = ThemePreset::all().len();
                if let Some(ref picker) = self.theme_picker {
                    let next = if up {
                        picker.selected_idx.saturating_sub(1)
                    } else if count == 0 {
                        0
                    } else {
                        (picker.selected_idx + 1).min(count - 1)
                    };
                    self.preview_theme_at(next);
                }
            }
            SettingsModalTab::Colors => {
                let count = ordered_color_fields().len();
                if let Some(ref mut picker) = self.theme_picker {
                    picker.color_selected = if up {
                        picker.color_selected.saturating_sub(1)
                    } else if count == 0 {
                        0
                    } else {
                        (picker.color_selected + 1).min(count - 1)
                    };
                }
            }
            SettingsModalTab::Settings => {
                let count = settings_modal_rows(self).len();
                if let Some(ref mut picker) = self.theme_picker {
                    picker.settings_selected = if up {
                        picker.settings_selected.saturating_sub(1)
                    } else if count == 0 {
                        0
                    } else {
                        (picker.settings_selected + 1).min(count - 1)
                    };
                }
            }
        }
    }

    fn apply_color_override_value(&mut self, token: &str, value: Option<String>) {
        match value.as_deref() {
            Some(val) => {
                self.theme_overrides
                    .insert(token.to_string(), val.to_string());
                if let Some(ref mut picker) = self.theme_picker {
                    picker
                        .original_overrides
                        .insert(token.to_string(), val.to_string());
                }
                self.recompute_theme_palette();
                self.status_notice = Some(format!("Color '{token}' = {val}"));
            }
            None => {
                self.theme_overrides.remove(token);
                if let Some(ref mut picker) = self.theme_picker {
                    picker.original_overrides.remove(token);
                }
                self.recompute_theme_palette();
                self.status_notice = Some(format!("Color '{token}' reset to preset default"));
            }
        }
        self.pending_actions
            .push_back(AppAction::SaveThemeColorOverride {
                token: token.to_string(),
                value,
            });
    }

    pub(crate) fn cycle_selected_color_swatch(&mut self) {
        if self
            .theme_picker
            .as_ref()
            .is_some_and(|p| p.color_input.is_some())
        {
            return;
        }
        let fields = ordered_color_fields();
        let Some(idx) = self.theme_picker.as_ref().map(|p| p.color_selected) else {
            return;
        };
        let Some(&(token, _)) = fields.get(idx) else {
            return;
        };
        let swatches = color_swatches();
        if swatches.is_empty() {
            return;
        }
        let current_idx = match self.theme_overrides.get(token) {
            None => Some(0usize),
            Some(existing) => swatches
                .iter()
                .position(|&s| s.eq_ignore_ascii_case(existing.trim())),
        };
        let next_idx = current_idx.map(|i| (i + 1) % swatches.len()).unwrap_or(1);
        let next_swatch = swatches[next_idx];
        let next_value = if next_swatch.eq_ignore_ascii_case("default") {
            None
        } else {
            Some(next_swatch.to_string())
        };
        if let Some(ref mut picker) = self.theme_picker {
            picker.color_error = None;
        }
        self.apply_color_override_value(token, next_value);
    }

    pub(crate) fn reset_selected_color_override(&mut self) {
        let fields = ordered_color_fields();
        let Some(idx) = self.theme_picker.as_ref().map(|p| p.color_selected) else {
            return;
        };
        let Some(&(token, _)) = fields.get(idx) else {
            return;
        };
        if let Some(ref mut picker) = self.theme_picker {
            picker.color_error = None;
        }
        self.apply_color_override_value(token, None);
    }

    pub(crate) fn open_selected_color_input(&mut self) {
        let fields = ordered_color_fields();
        let Some(idx) = self.theme_picker.as_ref().map(|p| p.color_selected) else {
            return;
        };
        let Some(&(token, _)) = fields.get(idx) else {
            return;
        };
        let current_text = self
            .theme_overrides
            .get(token)
            .cloned()
            .unwrap_or_else(|| {
                self.theme_palette
                    .color_for_field(token)
                    .map(ThemePalette::format_color)
                    .unwrap_or_else(|| "default".to_string())
            });
        if let Some(ref mut picker) = self.theme_picker {
            picker.color_input = Some(current_text);
            picker.color_error = None;
        }
    }

    pub(crate) fn commit_color_input(&mut self) {
        let fields = ordered_color_fields();
        let Some((idx, raw)) = self
            .theme_picker
            .as_ref()
            .and_then(|p| p.color_input.as_ref().map(|s| (p.color_selected, s.clone())))
        else {
            return;
        };
        let Some(&(token, _)) = fields.get(idx) else {
            return;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default") {
            if let Some(ref mut picker) = self.theme_picker {
                picker.color_input = None;
                picker.color_error = None;
            }
            self.apply_color_override_value(token, None);
            return;
        }
        if ThemePalette::parse_color(trimmed).is_some() {
            if let Some(ref mut picker) = self.theme_picker {
                picker.color_input = None;
                picker.color_error = None;
            }
            self.apply_color_override_value(token, Some(trimmed.to_string()));
        } else if let Some(ref mut picker) = self.theme_picker {
            picker.color_error = Some(format!(
                "Invalid color '{trimmed}' (use #rrggbb, #rgb, named, or default)"
            ));
        }
    }

    pub(crate) fn toggle_setting_at(&mut self, idx: usize) {
        match idx {
            0 => {
                let next = !self.composer_autocomplete_enabled;
                self.composer_autocomplete_enabled = next;
                if next {
                    self.composer_completion_dismissed = false;
                    self.sync_composer_completion();
                } else {
                    self.composer_completion = None;
                }
                let val = if next { "on" } else { "off" };
                self.pending_actions.push_back(AppAction::SaveUiPreference {
                    key: "composer_autocomplete".to_string(),
                    value: val.to_string(),
                });
                self.status_notice = Some(format!("Composer autocomplete: {val}"));
            }
            1 => {
                let next_mode = match self.sidebar_layout.mode {
                    SidebarMode::Dynamic => SidebarMode::Fixed,
                    SidebarMode::Fixed => SidebarMode::Dynamic,
                };
                self.sidebar_layout.mode = next_mode;
                let val = match next_mode {
                    SidebarMode::Dynamic => "dynamic",
                    SidebarMode::Fixed => "fixed",
                };
                self.pending_actions.push_back(AppAction::SaveUiPreference {
                    key: "sidebar_mode".to_string(),
                    value: val.to_string(),
                });
                self.maybe_queue_terminal_resize();
                self.status_notice = Some(self.sidebar_layout.summary());
            }
            2 => {
                let next = !self.sidebar_layout.overflow;
                self.sidebar_layout.overflow = next;
                let val = if next { "on" } else { "off" };
                self.pending_actions.push_back(AppAction::SaveUiPreference {
                    key: "sidebar_overflow".to_string(),
                    value: val.to_string(),
                });
                self.maybe_queue_terminal_resize();
                self.status_notice = Some(self.sidebar_layout.summary());
            }
            3 => {
                let next_profile = match self.keymap_profile.as_deref() {
                    None => Some("macos".to_string()),
                    Some("macos") => Some("linux".to_string()),
                    _ => None,
                };
                self.keymap_profile = next_profile.clone();
                let provider = resolve_provider(self.keymap_profile.as_deref());
                self.keymap = self.keymap.with_provider_preserving_custom(&*provider);
                self.pending_actions
                    .push_back(AppAction::SaveKeymapProfile {
                        profile: next_profile,
                    });
                self.status_notice = Some(format!(
                    "Keymap profile: {}",
                    keymap_profile_label(self.keymap_profile.as_deref())
                ));
            }
            4 => {
                self.bang_interactive_shell = !self.bang_interactive_shell;
                self.pending_actions
                    .push_back(AppAction::SaveBangInteractiveShell {
                        interactive: self.bang_interactive_shell,
                    });
                let state_label = if self.bang_interactive_shell {
                    "on"
                } else {
                    "off"
                };
                self.status_notice = Some(format!("Interactive shell for ! commands: {state_label}"));
            }
            5 => {
                let (label, tag, _, slot) = CHROME_TOGGLE_ROWS[0];
                let field = slot(&mut self.chrome_visibility);
                *field = !*field;
                let enabled = *field;
                self.pending_actions
                    .push_back(AppAction::SaveChromeVisibility {
                        prefs: self.chrome_visibility.clone(),
                    });
                let state_label = if enabled { "shown" } else { "hidden" };
                self.status_notice = Some(format!("{tag} · {label}: {state_label}"));
            }
            6 => {
                self.dopamine.desktop_notifications = !self.dopamine.desktop_notifications;
                let val = if self.dopamine.desktop_notifications {
                    "true"
                } else {
                    "false"
                };
                self.pending_actions.push_back(AppAction::SaveUiPreference {
                    key: "desktop_notifications".to_string(),
                    value: val.to_string(),
                });
                let state_label = if self.dopamine.desktop_notifications {
                    "on"
                } else {
                    "off"
                };
                self.status_notice = Some(format!("Desktop notifications: {state_label}"));
            }
            7 => {
                let next = !self.mouse_capture;
                self.set_mouse_capture_enabled(next);
            }
            idx if (8..7 + CHROME_TOGGLE_ROWS.len()).contains(&idx) => {
                let (label, tag, _, slot) = CHROME_TOGGLE_ROWS[idx - 7];
                let field = slot(&mut self.chrome_visibility);
                *field = !*field;
                let enabled = *field;
                self.pending_actions
                    .push_back(AppAction::SaveChromeVisibility {
                        prefs: self.chrome_visibility.clone(),
                    });
                let state_label = if enabled { "shown" } else { "hidden" };
                self.status_notice = Some(format!("{tag} · {label}: {state_label}"));
            }
            idx if idx == 7 + CHROME_TOGGLE_ROWS.len() => {
                let next = match grein_core::prefs::normalize_tool_approval_policy_lossy(
                    &self.tool_approval_policy,
                ) {
                    "safe" => "ask",
                    "ask" => "auto",
                    _ => "safe",
                };
                self.tool_approval_policy = next.to_string();
                self.pending_actions.push_back(AppAction::SaveUiPreference {
                    key: "tool_approval_policy".to_string(),
                    value: next.to_string(),
                });
                self.status_notice =
                    Some(format!("Tool approvals: {}", tool_approval_policy_label(next)));
            }
            idx if idx == 8 + CHROME_TOGGLE_ROWS.len() && self.agent_providers.len() > 1 => {
                let available: Vec<(String, String, bool)> = self
                    .agent_providers
                    .iter()
                    .filter(|p| p.available)
                    .map(|p| (p.id.clone(), p.display_name.clone(), p.is_default))
                    .collect();
                if available.is_empty() {
                    self.status_notice =
                        Some("No available agent providers on PATH".to_string());
                    return;
                }
                let current_pos = available.iter().position(|(id, _, is_def)| {
                    self.default_agent_provider
                        .as_deref()
                        .map_or(*is_def, |pref| pref == id)
                });
                let next_pos = current_pos
                    .map(|i| (i + 1) % available.len())
                    .unwrap_or(0);
                let (id, name, _) = available[next_pos].clone();
                self.default_agent_provider = Some(id.clone());
                for p in &mut self.agent_providers {
                    p.is_default = p.id == id;
                }
                self.status_notice = Some(format!("Default agent provider: {name}"));
                self.pending_actions
                    .push_back(AppAction::SaveDefaultAgentProvider { provider: id });
            }
            idx if idx == 8 + CHROME_TOGGLE_ROWS.len() + usize::from(self.agent_providers.len() > 1)
                && self.profiles.len() > 1 =>
            {
                let current_pos = self.profiles.iter().position(|p| {
                    p.name.eq_ignore_ascii_case(&self.default_profile) || p.is_default
                });
                let next_pos = current_pos
                    .map(|i| (i + 1) % self.profiles.len())
                    .unwrap_or(0);
                let name = self.profiles[next_pos].name.clone();
                self.apply_local_default_profile(&name);
            }
            _ => {}
        }
    }

    pub(crate) fn handle_key_settings_modal(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_ctrl_alt = !ctrl && !alt;

        if self
            .theme_picker
            .as_ref()
            .is_some_and(|p| p.color_input.is_some())
        {
            match (key.code, ctrl, alt) {
                (KeyCode::Esc, false, false) | (KeyCode::Char('c' | 'C'), true, false) => {
                    if let Some(ref mut picker) = self.theme_picker {
                        picker.color_input = None;
                        picker.color_error = None;
                    }
                }
                (KeyCode::Enter, false, false) => {
                    self.commit_color_input();
                }
                (KeyCode::Backspace, false, false) => {
                    if let Some(ref mut picker) = self.theme_picker {
                        if let Some(ref mut buf) = picker.color_input {
                            buf.pop();
                        }
                        picker.color_error = None;
                    }
                }
                (KeyCode::Char('u' | 'U'), true, false) => {
                    if let Some(ref mut picker) = self.theme_picker {
                        if let Some(ref mut buf) = picker.color_input {
                            buf.clear();
                        }
                        picker.color_error = None;
                    }
                }
                _ if is_paste_key(key) => {
                    self.paste_from_clipboard();
                }
                (KeyCode::Char(ch), _, _) if is_altgr_char(ch, ctrl, alt) => {
                    if let Some(ref mut picker) = self.theme_picker {
                        if let Some(ref mut buf) = picker.color_input {
                            buf.push(ch);
                        }
                        picker.color_error = None;
                    }
                }
                _ => {}
            }
            return;
        }

        let Some(active_tab) = self.theme_picker.as_ref().map(|p| p.active_tab) else {
            return;
        };

        match (key.code, shift) {
            (KeyCode::Left, false)
            | (KeyCode::Char('h' | 'H'), _)
            | (KeyCode::BackTab, _)
            | (KeyCode::Tab, true)
                if no_ctrl_alt =>
            {
                self.switch_settings_modal_tab(active_tab.prev());
            }
            (KeyCode::Right, false) | (KeyCode::Char('l' | 'L'), _) | (KeyCode::Tab, false)
                if no_ctrl_alt =>
            {
                self.switch_settings_modal_tab(active_tab.next());
            }
            (KeyCode::Up, false) | (KeyCode::Char('k' | 'K'), _) if no_ctrl_alt => {
                self.step_settings_modal_selection(true);
            }
            (KeyCode::Down, false) | (KeyCode::Char('j' | 'J'), _) if no_ctrl_alt => {
                self.step_settings_modal_selection(false);
            }
            (KeyCode::Home, _) if no_ctrl_alt => match active_tab {
                SettingsModalTab::Themes => self.preview_theme_at(0),
                SettingsModalTab::Colors => {
                    if let Some(ref mut picker) = self.theme_picker {
                        picker.color_selected = 0;
                    }
                }
                SettingsModalTab::Settings => {
                    if let Some(ref mut picker) = self.theme_picker {
                        picker.settings_selected = 0;
                    }
                }
            },
            (KeyCode::End, _) if no_ctrl_alt => match active_tab {
                SettingsModalTab::Themes => {
                    let count = ThemePreset::all().len();
                    if count > 0 {
                        self.preview_theme_at(count - 1);
                    }
                }
                SettingsModalTab::Colors => {
                    let count = ordered_color_fields().len();
                    if let Some(ref mut picker) = self.theme_picker {
                        picker.color_selected = count.saturating_sub(1);
                    }
                }
                SettingsModalTab::Settings => {
                    let count = settings_modal_rows(self).len();
                    if let Some(ref mut picker) = self.theme_picker {
                        picker.settings_selected = count.saturating_sub(1);
                    }
                }
            },
            (KeyCode::Enter, _) if no_ctrl_alt => match active_tab {
                SettingsModalTab::Themes => self.confirm_selected_theme(),
                SettingsModalTab::Colors => self.open_selected_color_input(),
                SettingsModalTab::Settings => {
                    let idx = self
                        .theme_picker
                        .as_ref()
                        .map(|p| p.settings_selected)
                        .unwrap_or(0);
                    self.toggle_setting_at(idx);
                }
            },
            (KeyCode::Char(' '), _) if no_ctrl_alt => match active_tab {
                SettingsModalTab::Themes => {}
                SettingsModalTab::Colors => self.cycle_selected_color_swatch(),
                SettingsModalTab::Settings => {
                    let idx = self
                        .theme_picker
                        .as_ref()
                        .map(|p| p.settings_selected)
                        .unwrap_or(0);
                    self.toggle_setting_at(idx);
                }
            },
            (KeyCode::Char('c' | 'C'), _) if no_ctrl_alt => {
                if active_tab == SettingsModalTab::Colors {
                    self.cycle_selected_color_swatch();
                }
            }
            (KeyCode::Char('r' | 'R') | KeyCode::Backspace | KeyCode::Delete, _) if no_ctrl_alt => {
                if active_tab == SettingsModalTab::Colors {
                    self.reset_selected_color_override();
                }
            }
            (KeyCode::Esc | KeyCode::Char('q' | 'Q'), _) if no_ctrl_alt => {
                self.close_settings_modal_reverting();
            }
            (KeyCode::Char('c' | 'C'), _) if ctrl && !alt => {
                self.close_settings_modal_reverting();
            }
            _ => {}
        }
    }
}
