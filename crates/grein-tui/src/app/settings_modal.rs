use std::collections::{BTreeMap, BTreeSet};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::theme::{
    color_swatches_for, ordered_color_fields, SettingsModalTab, ThemePalette, ThemePickerModal,
    ThemePreset,
};

use super::editing::is_paste_key;
use super::settings_rows::{is_sidebar_stepper_row, settings_modal_row_specs, settings_modal_rows};
use super::types::{App, AppAction, OverlayModal};

impl App {
    pub fn open_theme_picker_on_tab(&mut self, tab: SettingsModalTab) {
        self.prepare_for_modal();
        let mut modal = ThemePickerModal::new(self.ui_prefs.theme_preset, self.ui_prefs.theme_overrides.clone());
        modal.active_tab = tab;
        self.interaction.settings_modal_hit_map = None;
        self.interaction.settings_color_cursor = 0;
        self.modals.active = Some(OverlayModal::Settings(modal));
    }

    pub(crate) fn recompute_theme_palette(&mut self) {
        self.ui_prefs.theme_palette =
            ThemePalette::from_prefs(Some(self.ui_prefs.theme_preset.as_str()), &self.ui_prefs.theme_overrides);
    }

    pub(crate) fn switch_settings_modal_tab(&mut self, tab: SettingsModalTab) {
        let mut reverted = false;
        let mut preset_orig = None;
        if let Some(picker) = self.modals.settings_mut() {
            let old_tab = picker.active_tab;
            if old_tab == SettingsModalTab::Themes && tab != SettingsModalTab::Themes {
                preset_orig = Some(picker.original_preset);
                picker.selected_idx = ThemePreset::all()
                    .iter()
                    .position(|&p| p == picker.original_preset)
                    .unwrap_or(0);
                reverted = true;
            }
            picker.active_tab = tab;
            picker.color_input = None;
            picker.color_error = None;
            self.interaction.settings_color_cursor = 0;
        }
        if reverted {
            if let Some(p) = preset_orig {
                self.ui_prefs.theme_preset = p;
            }
            self.recompute_theme_palette();
        }
    }

    fn push_color_override_diff_actions(&mut self, original: &BTreeMap<String, String>) -> usize {
        let mut count = 0usize;
        for (token, val) in &self.ui_prefs.theme_overrides {
            if original.get(token) != Some(val) {
                self.pending_actions
                    .push_back(AppAction::SaveThemeColorOverride {
                        token: token.clone(),
                        value: Some(val.clone()),
                    });
                count += 1;
            }
        }
        for token in original.keys() {
            if !self.ui_prefs.theme_overrides.contains_key(token) {
                self.pending_actions
                    .push_back(AppAction::SaveThemeColorOverride {
                        token: token.clone(),
                        value: None,
                    });
                count += 1;
            }
        }
        count
    }

    pub(crate) fn confirm_selected_theme(&mut self) {
        if let Some(OverlayModal::Settings(picker)) = self.modals.active.take() {
            self.interaction.settings_modal_hit_map = None;
            self.interaction.settings_color_cursor = 0;
            let preset = ThemePreset::all()
                .get(picker.selected_idx)
                .copied()
                .unwrap_or(ThemePreset::TokyoNight);
            self.ui_prefs.theme_preset = preset;
            if preset == picker.original_preset {
                self.recompute_theme_palette();
                self.push_color_override_diff_actions(&picker.original_overrides);
            } else {
                let mut cleared_tokens: BTreeSet<String> =
                    self.ui_prefs.theme_overrides.keys().cloned().collect();
                cleared_tokens.extend(picker.original_overrides.keys().cloned());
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
            }
            self.interaction.status_notice = Some(format!("Theme: {}", preset.display_name()));
        }
    }

    pub(crate) fn confirm_color_overrides(&mut self) {
        if let Some(OverlayModal::Settings(picker)) = self.modals.active.take() {
            self.interaction.settings_modal_hit_map = None;
            self.interaction.settings_color_cursor = 0;
            let changed = self.push_color_override_diff_actions(&picker.original_overrides);
            if changed > 0 {
                self.interaction.status_notice = Some("Colors saved".to_string());
            }
        }
    }

    pub(crate) fn close_settings_modal_reverting(&mut self) {
        if matches!(self.modals.active, Some(OverlayModal::Settings(_))) {
            let Some(OverlayModal::Settings(picker)) = self.modals.active.take() else {
                return;
            };
            self.interaction.settings_modal_hit_map = None;
            self.interaction.settings_color_cursor = 0;
            let had_uncommitted_preview = self.ui_prefs.theme_preset != picker.original_preset
                || self.ui_prefs.theme_overrides != picker.original_overrides;
            self.ui_prefs.theme_preset = picker.original_preset;
            self.ui_prefs.theme_overrides = picker.original_overrides;
            self.recompute_theme_palette();
            if had_uncommitted_preview {
                self.interaction.status_notice = Some("Theme preview cancelled".to_string());
            }
        }
    }

    pub(crate) fn step_settings_modal_selection(&mut self, up: bool) {
        if self
            .modals
            .settings()
            .is_some_and(|p| p.color_input.is_some())
        {
            return;
        }
        let Some(active_tab) = self.modals.settings().map(|p| p.active_tab) else {
            return;
        };
        match active_tab {
            SettingsModalTab::Themes => {
                let count = ThemePreset::all().len();
                if let Some(picker) = self.modals.settings() {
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
                if let Some(picker) = self.modals.settings_mut() {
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
                if let Some(picker) = self.modals.settings_mut() {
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

    fn apply_color_override_draft(&mut self, token: &str, value: Option<String>) {
        match value.as_deref() {
            Some(val) => {
                self.ui_prefs
                    .theme_overrides
                    .insert(token.to_string(), val.to_string());
                self.recompute_theme_palette();
                self.interaction.status_notice = Some(format!("Color '{token}' preview: {val}"));
            }
            None => {
                self.ui_prefs.theme_overrides.remove(token);
                self.recompute_theme_palette();
                self.interaction.status_notice =
                    Some(format!("Color '{token}' reset preview"));
            }
        }
    }

    pub(crate) fn cycle_selected_color_swatch(&mut self) {
        self.cycle_selected_color_swatch_dir(true);
    }

    pub(crate) fn cycle_selected_color_swatch_dir(&mut self, forward: bool) {
        if self
            .modals
            .settings()
            .is_some_and(|p| p.color_input.is_some())
        {
            return;
        }
        let fields = ordered_color_fields();
        let Some(idx) = self.modals.settings().map(|p| p.color_selected) else {
            return;
        };
        let Some(&(token, _)) = fields.get(idx) else {
            return;
        };
        let swatches = color_swatches_for(token, self.ui_prefs.theme_preset.tone());
        if swatches.is_empty() {
            return;
        }
        let current_idx = match self.ui_prefs.theme_overrides.get(token) {
            None => Some(0usize),
            Some(existing) => swatches
                .iter()
                .position(|&s| s.eq_ignore_ascii_case(existing.trim())),
        };
        let next_idx = if forward {
            current_idx.map(|i| (i + 1) % swatches.len()).unwrap_or(1 % swatches.len())
        } else {
            current_idx
                .map(|i| if i == 0 { swatches.len() - 1 } else { i - 1 })
                .unwrap_or(swatches.len() - 1)
        };
        let next_swatch = swatches[next_idx];
        let next_value = if next_swatch.eq_ignore_ascii_case("default") {
            None
        } else {
            Some(next_swatch.to_string())
        };
        if let Some(picker) = self.modals.settings_mut() {
            picker.color_error = None;
        }
        self.apply_color_override_draft(token, next_value);
    }

    pub(crate) fn reset_selected_color_override(&mut self) {
        let fields = ordered_color_fields();
        let Some(idx) = self.modals.settings().map(|p| p.color_selected) else {
            return;
        };
        let Some(&(token, _)) = fields.get(idx) else {
            return;
        };
        if let Some(picker) = self.modals.settings_mut() {
            picker.color_error = None;
        }
        self.apply_color_override_draft(token, None);
    }

    pub(crate) fn open_selected_color_input(&mut self) {
        let fields = ordered_color_fields();
        let Some(idx) = self.modals.settings().map(|p| p.color_selected) else {
            return;
        };
        let Some(&(token, _)) = fields.get(idx) else {
            return;
        };
        let current_text = self
            .ui_prefs
            .theme_overrides
            .get(token)
            .cloned()
            .unwrap_or_else(|| {
                self.ui_prefs.theme_palette
                    .color_for_field(token)
                    .map(ThemePalette::format_color)
                    .unwrap_or_else(|| "default".to_string())
            });
        let cursor_init = current_text.len();
        if let Some(picker) = self.modals.settings_mut() {
            picker.color_input = Some(current_text);
            picker.color_error = None;
            self.interaction.settings_color_cursor = cursor_init;
        }
    }

    pub(crate) fn commit_color_input(&mut self) {
        let fields = ordered_color_fields();
        let Some((idx, raw)) = self
            .modals
            .settings()
            .and_then(|p| p.color_input.as_ref().map(|s| (p.color_selected, s.clone())))
        else {
            return;
        };
        let Some(&(token, _)) = fields.get(idx) else {
            return;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default") {
            if let Some(picker) = self.modals.settings_mut() {
                picker.color_input = None;
                picker.color_error = None;
            }
            self.interaction.settings_color_cursor = 0;
            self.apply_color_override_draft(token, None);
            return;
        }
        if ThemePalette::parse_color(trimmed).is_some() {
            if let Some(picker) = self.modals.settings_mut() {
                picker.color_input = None;
                picker.color_error = None;
            }
            self.interaction.settings_color_cursor = 0;
            self.apply_color_override_draft(token, Some(trimmed.to_string()));
        } else if let Some(picker) = self.modals.settings_mut() {
            picker.color_error = Some(format!(
                "Invalid color '{trimmed}' (use #rrggbb, #rgb, named, or default)"
            ));
        }
    }


    pub(crate) fn handle_key_settings_modal(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_ctrl_alt = !ctrl && !alt;

        if self
            .modals
            .settings()
            .is_some_and(|p| p.color_input.is_some())
        {
            match (key.code, ctrl, alt) {
                (KeyCode::Esc, false, false) | (KeyCode::Char('c' | 'C'), true, false) => {
                    if let Some(picker) = self.modals.settings_mut() {
                        picker.color_input = None;
                        picker.color_error = None;
                    }
                    self.interaction.settings_color_cursor = 0;
                    self.interaction.settings_modal_hit_map = None;
                }
                (KeyCode::Enter, false, false) => {
                    self.commit_color_input();
                    self.interaction.settings_modal_hit_map = None;
                }
                _ if is_paste_key(key) => {
                    self.paste_from_clipboard();
                }
                _ => {
                    let mut cursor = self.interaction.settings_color_cursor;
                    if let Some(picker) = self.modals.settings_mut() {
                        if let Some(ref mut buf) = picker.color_input {
                            let outcome =
                                crate::ui::apply_edit_key_to(buf, &mut cursor, key, true);
                            if outcome.text_changed() {
                                picker.color_error = None;
                            }
                        }
                    }
                    self.interaction.settings_color_cursor = cursor;
                }
            }
            return;
        }

        let Some(active_tab) = self.modals.settings().map(|p| p.active_tab) else {
            return;
        };

        if no_ctrl_alt && active_tab == SettingsModalTab::Settings {
            let idx = self
                .modals
                .settings()
                .map(|p| p.settings_selected)
                .unwrap_or(0);
            let on_stepper = settings_modal_row_specs(self)
                .get(idx)
                .is_some_and(|(id, _, _)| is_sidebar_stepper_row(*id));
            if on_stepper {
                match key.code {
                    KeyCode::Left => {
                        self.interaction.settings_modal_hit_map = None;
                        self.adjust_setting_at(idx, if shift { -5 } else { -1 });
                        return;
                    }
                    KeyCode::Char('-') => {
                        self.interaction.settings_modal_hit_map = None;
                        self.adjust_setting_at(idx, -1);
                        return;
                    }
                    KeyCode::Right => {
                        self.interaction.settings_modal_hit_map = None;
                        self.adjust_setting_at(idx, if shift { 5 } else { 1 });
                        return;
                    }
                    KeyCode::Char('+' | '=') => {
                        self.interaction.settings_modal_hit_map = None;
                        self.adjust_setting_at(idx, 1);
                        return;
                    }
                    KeyCode::Char('r' | 'R') | KeyCode::Backspace | KeyCode::Delete => {
                        self.interaction.settings_modal_hit_map = None;
                        self.reset_setting_at(idx);
                        return;
                    }
                    _ => {}
                }
            }
        }

        match (key.code, shift) {
            (KeyCode::Left, false) if no_ctrl_alt && active_tab == SettingsModalTab::Colors => {
                self.interaction.settings_modal_hit_map = None;
                self.cycle_selected_color_swatch_dir(false);
            }
            (KeyCode::Right, false) if no_ctrl_alt && active_tab == SettingsModalTab::Colors => {
                self.interaction.settings_modal_hit_map = None;
                self.cycle_selected_color_swatch_dir(true);
            }
            (KeyCode::Left, false)
            | (KeyCode::Char('h' | 'H'), _)
            | (KeyCode::BackTab, _)
            | (KeyCode::Tab, true)
                if no_ctrl_alt =>
            {
                self.interaction.settings_modal_hit_map = None;
                self.switch_settings_modal_tab(active_tab.prev());
            }
            (KeyCode::Right, false) | (KeyCode::Char('l' | 'L'), _) | (KeyCode::Tab, false)
                if no_ctrl_alt =>
            {
                self.interaction.settings_modal_hit_map = None;
                self.switch_settings_modal_tab(active_tab.next());
            }
            (KeyCode::Up, false) | (KeyCode::Char('k' | 'K'), _) if no_ctrl_alt => {
                self.interaction.settings_modal_hit_map = None;
                self.step_settings_modal_selection(true);
            }
            (KeyCode::Char('p' | 'P'), _) if ctrl && !alt => {
                self.interaction.settings_modal_hit_map = None;
                self.step_settings_modal_selection(true);
            }
            (KeyCode::Down, false) | (KeyCode::Char('j' | 'J'), _) if no_ctrl_alt => {
                self.interaction.settings_modal_hit_map = None;
                self.step_settings_modal_selection(false);
            }
            (KeyCode::Char('n' | 'N'), _) if ctrl && !alt => {
                self.interaction.settings_modal_hit_map = None;
                self.step_settings_modal_selection(false);
            }
            (KeyCode::PageUp, false) if no_ctrl_alt => {
                self.interaction.settings_modal_hit_map = None;
                for _ in 0..10 {
                    self.step_settings_modal_selection(true);
                }
            }
            (KeyCode::PageDown, false) if no_ctrl_alt => {
                self.interaction.settings_modal_hit_map = None;
                for _ in 0..10 {
                    self.step_settings_modal_selection(false);
                }
            }
            (KeyCode::Home, _) if no_ctrl_alt => {
                self.interaction.settings_modal_hit_map = None;
                match active_tab {
                    SettingsModalTab::Themes => self.preview_theme_at(0),
                    SettingsModalTab::Colors => {
                        if let Some(picker) = self.modals.settings_mut() {
                            picker.color_selected = 0;
                        }
                    }
                    SettingsModalTab::Settings => {
                        if let Some(picker) = self.modals.settings_mut() {
                            picker.settings_selected = 0;
                        }
                    }
                }
            }
            (KeyCode::End, _) if no_ctrl_alt => {
                self.interaction.settings_modal_hit_map = None;
                match active_tab {
                    SettingsModalTab::Themes => {
                        let count = ThemePreset::all().len();
                        if count > 0 {
                            self.preview_theme_at(count - 1);
                        }
                    }
                    SettingsModalTab::Colors => {
                        let count = ordered_color_fields().len();
                        if let Some(picker) = self.modals.settings_mut() {
                            picker.color_selected = count.saturating_sub(1);
                        }
                    }
                    SettingsModalTab::Settings => {
                        let count = settings_modal_rows(self).len();
                        if let Some(picker) = self.modals.settings_mut() {
                            picker.settings_selected = count.saturating_sub(1);
                        }
                    }
                }
            }
            (KeyCode::Enter, _) if no_ctrl_alt => match active_tab {
                SettingsModalTab::Themes => self.confirm_selected_theme(),
                SettingsModalTab::Colors => self.confirm_color_overrides(),
                SettingsModalTab::Settings => {
                    self.interaction.settings_modal_hit_map = None;
                    let idx = self
                        .modals
                        .settings()
                        .map(|p| p.settings_selected)
                        .unwrap_or(0);
                    self.toggle_setting_at(idx);
                }
            },
            (KeyCode::Char('e' | 'E'), _) if no_ctrl_alt => {
                if active_tab == SettingsModalTab::Colors {
                    self.interaction.settings_modal_hit_map = None;
                    self.open_selected_color_input();
                }
            }
            (KeyCode::Char(' '), _) if no_ctrl_alt => {
                self.interaction.settings_modal_hit_map = None;
                match active_tab {
                    SettingsModalTab::Themes => {}
                    SettingsModalTab::Colors => self.cycle_selected_color_swatch(),
                    SettingsModalTab::Settings => {
                        let idx = self
                            .modals
                            .settings()
                            .map(|p| p.settings_selected)
                            .unwrap_or(0);
                        self.toggle_setting_at(idx);
                    }
                }
            }
            (KeyCode::Char('c' | 'C'), _) if no_ctrl_alt => {
                if active_tab == SettingsModalTab::Colors {
                    self.interaction.settings_modal_hit_map = None;
                    self.cycle_selected_color_swatch();
                }
            }
            (KeyCode::Char('r' | 'R') | KeyCode::Backspace | KeyCode::Delete, _) if no_ctrl_alt => {
                if active_tab == SettingsModalTab::Colors {
                    self.interaction.settings_modal_hit_map = None;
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
