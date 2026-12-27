use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Position;

use crate::theme::SettingsModalTab;

use super::types::{ActiveModal, App};

impl App {
    pub(super) fn handle_settings_modal_mouse(&mut self, mouse: MouseEvent) -> Option<bool> {
        if self.top_modal() != Some(ActiveModal::Settings) {
            return None;
        }
        let hit_map = self.interaction.settings_modal_hit_map?;
        let pos = Position::new(mouse.column, mouse.row);
        let handled = match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if !hit_map.popup_area.contains(pos) {
                    self.close_settings_modal_reverting();
                    true
                } else if hit_map.prev_tab_rect.contains(pos) {
                    let prev = self
                        .modals
                        .settings()
                        .map(|p| p.active_tab.prev())
                        .unwrap_or(SettingsModalTab::Themes);
                    self.switch_settings_modal_tab(prev);
                    true
                } else if hit_map.next_tab_rect.contains(pos) {
                    let next = self
                        .modals
                        .settings()
                        .map(|p| p.active_tab.next())
                        .unwrap_or(SettingsModalTab::Themes);
                    self.switch_settings_modal_tab(next);
                    true
                } else if let Some((tab, _)) = hit_map
                    .tab_rects
                    .iter()
                    .find(|(_, rect)| rect.contains(pos))
                    .copied()
                {
                    self.switch_settings_modal_tab(tab);
                    true
                } else if hit_map.list_area.contains(pos) {
                    let row = usize::from(pos.y - hit_map.list_area.y) + hit_map.scroll_offset;
                    if row < hit_map.item_count {
                        let active_tab = self
                            .modals
                            .settings()
                            .map(|p| p.active_tab)
                            .unwrap_or(SettingsModalTab::Themes);
                        match active_tab {
                            SettingsModalTab::Themes => {
                                let already_selected = self
                                    .modals
                                    .settings()
                                    .is_some_and(|p| p.selected_idx == row);
                                if already_selected {
                                    self.confirm_selected_theme();
                                } else {
                                    self.preview_theme_at(row);
                                }
                            }
                            SettingsModalTab::Colors => {
                                if let Some(token_idx) = crate::theme::color_row_token_index(row) {
                                    let (already_selected, editing) = self
                                        .modals
                                        .settings()
                                        .map(|p| {
                                            (p.color_selected == token_idx, p.color_input.is_some())
                                        })
                                        .unwrap_or((false, false));
                                    if already_selected {
                                        if !editing {
                                            self.cycle_selected_color_swatch();
                                        }
                                    } else if let Some(picker) = self.modals.settings_mut() {
                                        picker.color_input = None;
                                        picker.color_error = None;
                                        picker.color_selected = token_idx;
                                    }
                                }
                            }
                            SettingsModalTab::Settings => {
                                if let Some(picker) = self.modals.settings_mut() {
                                    picker.settings_selected = row;
                                }
                                self.toggle_setting_at(row);
                                self.interaction.settings_modal_hit_map = None;
                            }
                        }
                    }
                    true
                } else {
                    true
                }
            }
            MouseEventKind::Down(MouseButton::Right) if hit_map.popup_area.contains(pos) => {
                let next = self
                    .modals
                    .settings()
                    .map(|p| p.active_tab.next())
                    .unwrap_or(SettingsModalTab::Themes);
                self.switch_settings_modal_tab(next);
                true
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                if hit_map.popup_area.contains(pos) =>
            {
                let is_up = matches!(mouse.kind, MouseEventKind::ScrollUp);
                if !self
                    .modals
                    .settings()
                    .is_some_and(|p| p.color_input.is_some())
                {
                    self.interaction.settings_modal_hit_map = None;
                }
                self.step_settings_modal_selection(is_up);
                true
            }
            _ => false,
        };
        Some(handled)
    }
}
