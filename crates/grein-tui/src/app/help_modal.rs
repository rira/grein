use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::editing::is_paste_key;
use super::modal_host::PendingActionKind;
use super::types::{ActiveModal, App, AppAction, UrgentModal};

impl App {
    pub(super) fn handle_key_modals(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_ctrl_alt = !ctrl && !alt;

        let Some(modal) = self.modals.top_modal() else {
            return false;
        };
        self.interaction.pending_g_prefix = false;

        match modal {
            ActiveModal::Permission => self.handle_key_permission_modal(key),
            ActiveModal::ProfileEnterConfirm => self.handle_key_profile_enter_confirm(key),
            ActiveModal::WorktreeDelete => {
                if let Some(UrgentModal::WorktreeDelete(pending)) =
                    self.modals.urgent_queue.front().cloned()
                {
                    match key.code {
                        KeyCode::Char('y' | 'Y') if no_ctrl_alt => {
                            self.modals.clear_worktree_delete();
                            self.interaction.status_notice =
                                Some(format!("Deleting worktree {}...", pending.label));
                            self.pending_actions.push_back(AppAction::RemoveWorktree {
                                path: pending.path,
                                force: pending.force,
                            });
                        }
                        KeyCode::Char('n' | 'N') | KeyCode::Esc if no_ctrl_alt => {
                            self.modals.clear_worktree_delete();
                            self.interaction.status_notice =
                                Some("Delete worktree cancelled".to_string());
                        }
                        KeyCode::Char('c' | 'C') if ctrl && !alt => {
                            self.modals.clear_worktree_delete();
                            self.interaction.status_notice =
                                Some("Delete worktree cancelled".to_string());
                        }
                        _ => {}
                    }
                }
            }
            ActiveModal::ThreadDelete => {
                if let Some(UrgentModal::ThreadDelete(pending)) =
                    self.modals.urgent_queue.front().cloned()
                {
                    match key.code {
                        KeyCode::Char('y' | 'Y') if no_ctrl_alt => {
                            self.modals.clear_thread_delete();
                            self.request_delete_thread(pending.thread_id);
                        }
                        KeyCode::Char('n' | 'N') | KeyCode::Esc if no_ctrl_alt => {
                            self.modals.clear_thread_delete();
                            self.interaction.status_notice = Some("Delete cancelled".to_string());
                        }
                        KeyCode::Char('c' | 'C') if ctrl && !alt => {
                            self.modals.clear_thread_delete();
                            self.interaction.status_notice = Some("Delete cancelled".to_string());
                        }
                        _ => {}
                    }
                }
            }
            ActiveModal::ActionConfirm => {
                if let Some(UrgentModal::ActionConfirm(pending)) =
                    self.modals.urgent_queue.front().cloned()
                {
                    let cancel_msg = match pending.kind {
                        PendingActionKind::ClearSession { .. } => "Clear cancelled",
                        PendingActionKind::PruneWorktrees { .. } => "Prune cancelled",
                    };
                    match key.code {
                        KeyCode::Char('y' | 'Y') if no_ctrl_alt => {
                            self.modals.clear_action_confirm();
                            match pending.kind {
                                PendingActionKind::ClearSession { thread_id, .. } => {
                                    self.perform_clear_session(thread_id);
                                }
                                PendingActionKind::PruneWorktrees { .. } => {
                                    self.perform_prune_worktrees();
                                }
                            }
                        }
                        KeyCode::Char('n' | 'N') | KeyCode::Esc if no_ctrl_alt => {
                            self.modals.clear_action_confirm();
                            self.interaction.status_notice = Some(cancel_msg.to_string());
                        }
                        KeyCode::Char('c' | 'C') if ctrl && !alt => {
                            self.modals.clear_action_confirm();
                            self.interaction.status_notice = Some(cancel_msg.to_string());
                        }
                        _ => {}
                    }
                }
            }
            ActiveModal::QuitConfirm => match key.code {
                KeyCode::Char('y' | 'Y') if no_ctrl_alt => {
                    self.modals.clear_quit_confirm();
                    self.should_quit = true;
                }
                KeyCode::Char('n' | 'N') | KeyCode::Esc if no_ctrl_alt => {
                    self.modals.clear_quit_confirm();
                    self.interaction.status_notice = Some("Quit cancelled".to_string());
                }
                KeyCode::Char('c' | 'C') if ctrl && !alt => {
                    self.modals.clear_quit_confirm();
                    self.interaction.status_notice = Some("Quit cancelled".to_string());
                }
                _ => {}
            },
            ActiveModal::Palette => self.handle_key_palette(key),
            ActiveModal::Settings => self.handle_key_theme_picker(key),
            ActiveModal::AgentPicker => self.handle_key_agent_picker(key),
            ActiveModal::ProfilePicker => self.handle_key_profile_picker(key),
            ActiveModal::ConfigPicker => self.handle_key_config_picker(key),
            ActiveModal::SessionPicker => self.handle_key_session_picker(key),
            ActiveModal::QuickSwitcher => self.handle_key_quick_switcher(key),
            ActiveModal::PinSlotPicker => {
                self.handle_key_pin_slot_picker_with_nav(key, ctrl, alt, shift)
            }
            ActiveModal::Help => self.handle_key_help_modal(key, ctrl, alt, shift),
            ActiveModal::SideQuestion => self.handle_key_side_question_modal(key, ctrl, alt, shift),
            ActiveModal::RaceLaunch => self.handle_key_race_launch_modal(key),
        }

        self.sync_focus_out();
        true
    }

    fn handle_key_pin_slot_picker_with_nav(
        &mut self,
        key: KeyEvent,
        ctrl: bool,
        alt: bool,
        shift: bool,
    ) {
        match (key.code, ctrl, alt, shift) {
            (KeyCode::Char('n' | 'N'), true, false, _) => {
                if let Some(modal) = self.modals.pin_slot_picker_mut() {
                    modal.cycle_next();
                }
            }
            (KeyCode::Char('p' | 'P'), true, false, _) => {
                if let Some(modal) = self.modals.pin_slot_picker_mut() {
                    modal.cycle_prev();
                }
            }
            (KeyCode::PageDown, false, false, false) => {
                if let Some(modal) = self.modals.pin_slot_picker_mut() {
                    if !modal.options.is_empty() {
                        modal.selected_index =
                            (modal.selected_index + 4).min(modal.options.len() - 1);
                    }
                }
            }
            (KeyCode::PageUp, false, false, false) => {
                if let Some(modal) = self.modals.pin_slot_picker_mut() {
                    modal.selected_index = modal.selected_index.saturating_sub(4);
                }
            }
            (KeyCode::Home, false, false, false) => {
                if let Some(modal) = self.modals.pin_slot_picker_mut() {
                    modal.selected_index = 0;
                }
            }
            (KeyCode::End, false, false, false) => {
                if let Some(modal) = self.modals.pin_slot_picker_mut() {
                    modal.selected_index = modal.options.len().saturating_sub(1);
                }
            }
            _ => self.handle_key_pin_slot_picker(key),
        }
    }

    fn handle_key_help_modal(&mut self, key: KeyEvent, ctrl: bool, alt: bool, shift: bool) {
        let no_ctrl_alt = !ctrl && !alt;
        let has_frame_area = self.interaction.last_frame_area.is_some();
        let Some(help) = self.modals.help() else {
            return;
        };
        let filter_active = help.filter_active;
        let max_scroll = help.max_scroll;
        let clamp_help = |val: u16| -> u16 {
            if has_frame_area {
                val.min(max_scroll)
            } else {
                val
            }
        };

        if filter_active {
            match (key.code, ctrl, alt) {
                (KeyCode::Esc, false, false) | (KeyCode::Char('c' | 'C'), true, false) => {
                    if let Some(help) = self.modals.help_mut() {
                        help.filter_active = false;
                        help.filter_input.clear();
                        help.scroll_offset = 0;
                    }
                }
                (KeyCode::Enter, false, false) => {
                    if let Some(help) = self.modals.help_mut() {
                        help.filter_active = false;
                    }
                }
                (KeyCode::Up, false, false) | (KeyCode::Char('p' | 'P'), true, false)
                    if !shift || key.code != KeyCode::Up =>
                {
                    if let Some(help) = self.modals.help_mut() {
                        help.scroll_offset = help.scroll_offset.saturating_sub(1);
                    }
                }
                (KeyCode::Down, false, false) | (KeyCode::Char('n' | 'N'), true, false)
                    if !shift || key.code != KeyCode::Down =>
                {
                    if let Some(help) = self.modals.help_mut() {
                        help.scroll_offset = clamp_help(help.scroll_offset.saturating_add(1));
                    }
                }
                (KeyCode::PageUp, false, false) => {
                    if let Some(help) = self.modals.help_mut() {
                        help.scroll_offset = help.scroll_offset.saturating_sub(10);
                    }
                }
                (KeyCode::PageDown, false, false) => {
                    if let Some(help) = self.modals.help_mut() {
                        help.scroll_offset = clamp_help(help.scroll_offset.saturating_add(10));
                    }
                }
                _ if is_paste_key(key) => {
                    self.paste_from_clipboard();
                }
                _ => {
                    if let Some(help) = self.modals.help_mut() {
                        let outcome = help.filter_input.apply_key(key, true);
                        if outcome.text_changed() {
                            help.scroll_offset = 0;
                        }
                    }
                }
            }
        } else {
            match (key.code, shift) {
                (KeyCode::Char('/'), _) if no_ctrl_alt => {
                    if let Some(help) = self.modals.help_mut() {
                        help.filter_active = true;
                        help.filter_input.cursor = help.filter_input.buffer.len();
                    }
                }
                (KeyCode::Esc, _) if no_ctrl_alt => {
                    let has_query = self
                        .modals
                        .help()
                        .is_some_and(|h| !h.filter_input.buffer.is_empty());
                    if has_query {
                        if let Some(help) = self.modals.help_mut() {
                            help.filter_input.clear();
                            help.scroll_offset = 0;
                        }
                    } else {
                        self.modals.active = None;
                    }
                }
                (KeyCode::Char('q' | 'Q' | '?'), _) if no_ctrl_alt => {
                    self.modals.active = None;
                }
                (KeyCode::Char('c' | 'C'), _) if ctrl && !alt => {
                    self.modals.active = None;
                }
                (KeyCode::Down, false) | (KeyCode::Char('j' | 'J'), _) if no_ctrl_alt => {
                    if let Some(help) = self.modals.help_mut() {
                        help.scroll_offset = clamp_help(help.scroll_offset.saturating_add(1));
                    }
                }
                (KeyCode::Up, false) | (KeyCode::Char('k' | 'K'), _) if no_ctrl_alt => {
                    if let Some(help) = self.modals.help_mut() {
                        help.scroll_offset = help.scroll_offset.saturating_sub(1);
                    }
                }
                (KeyCode::PageDown, _) if no_ctrl_alt => {
                    if let Some(help) = self.modals.help_mut() {
                        help.scroll_offset = clamp_help(help.scroll_offset.saturating_add(10));
                    }
                }
                (KeyCode::Char('d' | 'D'), _) if ctrl && !alt => {
                    if let Some(help) = self.modals.help_mut() {
                        help.scroll_offset = clamp_help(help.scroll_offset.saturating_add(10));
                    }
                }
                (KeyCode::Char('f' | 'F'), _) if ctrl && !alt => {
                    if let Some(help) = self.modals.help_mut() {
                        help.scroll_offset = clamp_help(help.scroll_offset.saturating_add(20));
                    }
                }
                (KeyCode::PageUp, _) if no_ctrl_alt => {
                    if let Some(help) = self.modals.help_mut() {
                        help.scroll_offset = help.scroll_offset.saturating_sub(10);
                    }
                }
                (KeyCode::Char('u' | 'U'), _) if ctrl && !alt => {
                    if let Some(help) = self.modals.help_mut() {
                        help.scroll_offset = help.scroll_offset.saturating_sub(10);
                    }
                }
                (KeyCode::Char('b' | 'B'), _) if ctrl && !alt => {
                    if let Some(help) = self.modals.help_mut() {
                        help.scroll_offset = help.scroll_offset.saturating_sub(20);
                    }
                }
                (KeyCode::Home | KeyCode::Char('g'), _) if no_ctrl_alt => {
                    if let Some(help) = self.modals.help_mut() {
                        help.scroll_offset = 0;
                    }
                }
                (KeyCode::End | KeyCode::Char('G'), _) if no_ctrl_alt => {
                    if let Some(help) = self.modals.help_mut() {
                        help.scroll_offset = max_scroll;
                    }
                }
                _ => {}
            }
        }
    }
}
