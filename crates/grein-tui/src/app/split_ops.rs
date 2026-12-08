use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::keymap::BindableAction;
use crate::split::{
    PinSlotPickerModal, SlotAssignment, SlotId, SplitDirection, MAX_PINNED_PANES,
};

use super::types::{App, AppAction, FocusedPane, SidebarView};

impl App {
    fn sync_stage_before_pin(&mut self) {
        if !self.split.is_split()
            && self.split.active_stage.is_none()
            && !self.active_thread_id.is_empty()
            && self.threads.iter().any(|t| t.id == self.active_thread_id)
        {
            self.split.active_stage = Some(self.active_thread_id.clone());
        }
    }

    fn resolve_thread_for_split_cmd(&self, query: &str) -> Option<String> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(t) = self.threads.iter().find(|t| t.id == trimmed) {
            return Some(t.id.clone());
        }
        let lower = trimmed.to_ascii_lowercase();
        self.threads
            .iter()
            .find(|t| {
                t.title.eq_ignore_ascii_case(trimmed)
                    || t.custom_name
                        .as_deref()
                        .is_some_and(|n| n.eq_ignore_ascii_case(trimmed))
                    || self
                        .display_title_for(&t.id, &t.title)
                        .to_ascii_lowercase()
                        == lower
            })
            .map(|t| t.id.clone())
    }

    pub(super) fn handle_manage_pin_key(&mut self) {
        let (target_id, title) = self.selected_tree_thread_info();
        self.toggle_pin_or_open_picker(&target_id, &title);
    }

    pub fn toggle_pin_for_thread(&mut self, target_id: &str) {
        let fallback_title = self
            .threads
            .iter()
            .find(|t| t.id == target_id)
            .map(|t| t.title.clone())
            .unwrap_or_else(|| target_id.to_string());
        self.toggle_pin_or_open_picker(target_id, &fallback_title);
    }

    pub(super) fn toggle_pin_or_open_picker(&mut self, target_id: &str, fallback_title: &str) {
        if target_id.is_empty() || !self.threads.iter().any(|t| t.id == target_id) {
            self.set_persistent_notice("Cannot pin: no thread selected");
            return;
        }
        if self.split.is_pinned(target_id) {
            self.unpin_thread(target_id);
            return;
        }
        self.open_pin_slot_picker_for_thread(target_id, fallback_title);
    }

    pub(super) fn open_pin_slot_picker_for_thread(
        &mut self,
        target_id: &str,
        fallback_title: &str,
    ) {
        if target_id.is_empty() || !self.threads.iter().any(|t| t.id == target_id) {
            self.set_persistent_notice("Cannot pin: thread not found");
            return;
        }
        if self.split.is_pinned(target_id) {
            let label = self.display_title_for(target_id, fallback_title);
            self.set_persistent_notice(format!("Already pinned: {label}"));
            return;
        }
        if self.is_group_thread(target_id) {
            self.set_persistent_notice("Cannot pin group folders (Agent or Shell only)");
            return;
        }
        if self.split.pinned.len() >= MAX_PINNED_PANES {
            self.set_persistent_notice(
                "Cannot pin more than 3 panes (unpin one with p or :unpin)",
            );
            return;
        }
        self.sync_stage_before_pin();
        self.prepare_for_modal();
        let display_title = self.display_title_for(target_id, fallback_title);
        self.pin_slot_picker = Some(PinSlotPickerModal::for_split(
            &self.split,
            target_id.to_string(),
            display_title,
        ));
    }

    pub(super) fn apply_pin_slot_assignment(
        &mut self,
        target_id: &str,
        display_title: &str,
        option_title: &str,
        assignment: SlotAssignment,
    ) {
        self.sync_stage_before_pin();
        match self.split.pin_with_assignment(target_id, assignment) {
            Ok(()) => {
                self.split.rendered_panes.clear();
                self.maybe_request_pty_snapshot(target_id);
                self.maybe_queue_terminal_resize();
                self.set_positive_toast(format!("✓ Pinned {display_title} ({option_title})"));
            }
            Err(err) => {
                self.set_persistent_notice(format!("Cannot pin {display_title}: {err}"));
            }
        }
    }

    pub(super) fn unpin_thread(&mut self, target_id: &str) -> bool {
        let fallback_title = self
            .threads
            .iter()
            .find(|t| t.id == target_id)
            .map(|t| t.title.as_str())
            .unwrap_or(target_id);
        let display_title = self.display_title_for(target_id, fallback_title);
        if self.split.unpin(target_id) {
            self.split.rendered_panes.clear();
            self.maybe_queue_terminal_resize();
            self.set_positive_toast(format!("✓ Unpinned {display_title}"));
            true
        } else {
            self.set_persistent_notice(format!("Not pinned: {display_title}"));
            false
        }
    }

    pub(super) fn handle_key_pin_slot_picker(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let no_ctrl_alt = !ctrl && !alt;

        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'Q') if no_ctrl_alt => {
                self.pin_slot_picker = None;
                self.status_notice = Some("Pin cancelled".to_string());
            }
            KeyCode::Char('c' | 'C') if ctrl && !alt => {
                self.pin_slot_picker = None;
                self.status_notice = Some("Pin cancelled".to_string());
            }
            KeyCode::Char(c @ '1'..='4') if no_ctrl_alt && !shift => {
                let digit = (c as u8) - b'0';
                let selected = self
                    .pin_slot_picker
                    .as_ref()
                    .and_then(|modal| modal.option_for_digit(digit))
                    .map(|opt| (opt.title.clone(), opt.assignment));
                if let Some((opt_title, assignment)) = selected {
                    if let Some(modal) = self.pin_slot_picker.take() {
                        self.apply_pin_slot_assignment(
                            &modal.target_thread_id,
                            &modal.target_title,
                            &opt_title,
                            assignment,
                        );
                    }
                }
            }
            KeyCode::Enter if no_ctrl_alt => {
                if let Some(modal) = self.pin_slot_picker.take() {
                    if let Some(opt) = modal.selected_option().cloned() {
                        self.apply_pin_slot_assignment(
                            &modal.target_thread_id,
                            &modal.target_title,
                            &opt.title,
                            opt.assignment,
                        );
                    }
                }
            }
            KeyCode::Left | KeyCode::Char('h' | 'H') if no_ctrl_alt => {
                if let Some(ref mut modal) = self.pin_slot_picker {
                    modal.move_left();
                }
            }
            KeyCode::Right | KeyCode::Char('l' | 'L') if no_ctrl_alt => {
                if let Some(ref mut modal) = self.pin_slot_picker {
                    modal.move_right();
                }
            }
            KeyCode::Up | KeyCode::Char('k' | 'K') if no_ctrl_alt => {
                if let Some(ref mut modal) = self.pin_slot_picker {
                    modal.move_up();
                }
            }
            KeyCode::Down | KeyCode::Char('j' | 'J') if no_ctrl_alt => {
                if let Some(ref mut modal) = self.pin_slot_picker {
                    modal.move_down();
                }
            }
            KeyCode::Tab if no_ctrl_alt && !shift => {
                if let Some(ref mut modal) = self.pin_slot_picker {
                    modal.cycle_next();
                }
            }
            KeyCode::BackTab | KeyCode::Tab if no_ctrl_alt && shift => {
                if let Some(ref mut modal) = self.pin_slot_picker {
                    modal.cycle_prev();
                }
            }
            _ => {}
        }
    }

    pub(super) fn handle_manage_cycle_split_pane(&mut self) {
        if self.split.is_split() {
            self.cycle_split_focus(true);
        } else if !self.active_is_group() {
            self.focused_pane = if self.active_is_terminal() {
                FocusedPane::Terminal
            } else {
                FocusedPane::Composer
            };
        }
    }

    pub fn focus_split_slot(&mut self, slot: SlotId) -> bool {
        if !self.split.focus_slot(slot) {
            return false;
        }
        if let Some(tid) = self.split.thread_at_slot(slot.index()).map(str::to_string) {
            self.sidebar_view = SidebarView::Grein;
            self.sidebar_unhidden_by_manage = false;
            if self.threads.iter().any(|t| t.id == tid) {
                let _ = self.request_activate_thread(&tid, true);
            }
        } else {
            self.focus_tree();
            self.status_notice =
                Some("Active Stage is empty — select a thread in ᛇ Grein".to_string());
        }
        true
    }

    pub fn focus_split_direction(&mut self, dir: SplitDirection) -> bool {
        if !self.split.is_split() {
            return false;
        }
        let Some(target) = self.split.focus_direction(dir) else {
            return false;
        };
        self.focus_split_slot(target)
    }

    pub(crate) fn execute_focus_pane_direction(
        &mut self,
        action: BindableAction,
        dir: SplitDirection,
    ) {
        if self.split.is_split() {
            let _ = self.focus_split_direction(dir);
            return;
        }
        if self.focused_pane == FocusedPane::Terminal
            && !self.is_terminal_exited(&self.active_thread_id)
        {
            if let Some(chord) = self.keymap.chords_for(action).first().copied() {
                let app_cursor = self
                    .pty_screens
                    .get(&self.active_thread_id)
                    .is_some_and(|s| s.application_cursor);
                let key = KeyEvent::new(chord.code, chord.modifiers);
                if let Some(bytes) = crate::vt_input::encode_key_event(key, app_cursor) {
                    if !bytes.is_empty() {
                        self.pending_actions.push_back(AppAction::PtyWrite {
                            thread_id: self.active_thread_id.clone(),
                            bytes,
                        });
                    }
                }
            }
        }
    }

    pub fn cycle_split_focus(&mut self, forward: bool) {
        if !self.split.is_split() {
            if self.focused_pane == FocusedPane::Tree && !self.active_is_group() {
                self.focused_pane = if self.active_is_terminal() {
                    FocusedPane::Terminal
                } else {
                    FocusedPane::Composer
                };
            }
            return;
        }
        if forward {
            let _ = self.split.focus_next_pane();
        } else {
            let _ = self.split.focus_prev_pane();
        }
        let target = self.split.focused_pane;
        let _ = self.focus_split_slot(target);
    }

    pub(super) fn execute_pin_command(&mut self, rest: &str, from_palette: bool) {
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        let default_target = if from_palette {
            self.selected_or_active_thread_id()
        } else {
            self.active_thread_id.clone()
        };

        let (target_id, slot_digit): (String, Option<u8>) = match tokens.as_slice() {
            [] => (default_target, None),
            [single] => {
                if let Ok(digit) = single.parse::<u8>() {
                    if (1..=4).contains(&digit) {
                        (default_target, Some(digit))
                    } else {
                        self.set_persistent_notice("Slot must be 1..4");
                        return;
                    }
                } else if let Some(tid) = self.resolve_thread_for_split_cmd(single) {
                    (tid, None)
                } else {
                    self.set_persistent_notice(format!("Unknown thread: {single}"));
                    return;
                }
            }
            _ => {
                let last = tokens[tokens.len() - 1];
                if let Ok(digit) = last.parse::<u8>() {
                    let query = tokens[..tokens.len() - 1].join(" ");
                    let tid = if let Some(found) = self.resolve_thread_for_split_cmd(&query) {
                        found
                    } else {
                        self.set_persistent_notice(format!("Unknown thread: {query}"));
                        return;
                    };
                    if !(1..=4).contains(&digit) {
                        self.set_persistent_notice("Slot must be 1..4");
                        return;
                    }
                    (tid, Some(digit))
                } else if let Some(found) = self.resolve_thread_for_split_cmd(rest) {
                    (found, None)
                } else {
                    self.set_persistent_notice(format!("Unknown thread: {}", rest.trim()));
                    return;
                }
            }
        };

        let fallback_title = self
            .threads
            .iter()
            .find(|t| t.id == target_id)
            .map(|t| t.title.clone())
            .unwrap_or_else(|| target_id.clone());

        if let Some(digit) = slot_digit {
            if self.split.is_pinned(&target_id) {
                let label = self.display_title_for(&target_id, &fallback_title);
                self.set_persistent_notice(format!("Already pinned: {label}"));
                return;
            }
            if self.is_group_thread(&target_id) {
                self.set_persistent_notice("Cannot pin group folders (Agent or Shell only)");
                return;
            }
            if self.split.pinned.len() >= MAX_PINNED_PANES {
                self.set_persistent_notice(
                    "Cannot pin more than 3 panes (unpin one with p or :unpin)",
                );
                return;
            }
            self.sync_stage_before_pin();
            let display_title = self.display_title_for(&target_id, &fallback_title);
            let modal = PinSlotPickerModal::for_split(&self.split, &target_id, &display_title);
            if let Some(opt) = modal.option_for_digit(digit) {
                self.apply_pin_slot_assignment(
                    &target_id,
                    &display_title,
                    &opt.title,
                    opt.assignment,
                );
            } else {
                self.set_persistent_notice(format!("Slot {digit} is not available for current layout"));
            }
        } else {
            self.open_pin_slot_picker_for_thread(&target_id, &fallback_title);
        }
    }

    pub(super) fn execute_unpin_command(&mut self, rest: &str, from_palette: bool) {
        let trimmed = rest.trim();
        let target_id = if trimmed.is_empty() {
            if from_palette {
                self.selected_or_active_thread_id()
            } else {
                self.active_thread_id.clone()
            }
        } else if let Ok(slot_num) = trimmed.parse::<usize>() {
            if slot_num == 0 || slot_num > 4 {
                self.set_persistent_notice("Slot must be 1..4");
                return;
            }
            let Some(tid) = self.split.thread_at_slot(slot_num - 1).map(str::to_string) else {
                self.set_persistent_notice(format!("No thread in slot {slot_num}"));
                return;
            };
            tid
        } else if let Some(found) = self.resolve_thread_for_split_cmd(trimmed) {
            found
        } else {
            self.set_persistent_notice(format!("Unknown thread: {trimmed}"));
            return;
        };

        self.unpin_thread(&target_id);
    }

    pub(super) fn execute_unpin_all_command(&mut self) {
        let fallback = (!self.active_thread_id.is_empty()).then_some(self.active_thread_id.as_str());
        let removed = self.split.unpin_all(fallback);
        if removed == 0 {
            self.status_notice = Some("No panes are pinned".to_string());
        } else {
            self.split.rendered_panes.clear();
            self.maybe_queue_terminal_resize();
            self.set_positive_toast(format!("✓ Unpinned all ({removed}) pane(s)"));
        }
    }
}
