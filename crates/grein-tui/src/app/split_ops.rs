use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;

use crate::keymap::BindableAction;
use crate::split::{
    clamp_split_ratio, snap_row_ratio_to_neighbor, PinSlotOption, PinSlotPickerModal, SlotId,
    SplitDirection, SplitLayout, MAX_PINNED_PANES, MIN_SPLIT_PANE_HEIGHT, MIN_SPLIT_PANE_WIDTH,
};

use super::types::{App, AppAction, FocusedPane, OverlayModal, SidebarView};

impl App {
    pub(crate) fn is_worktree_diff_preview(&self) -> bool {
        self.interaction.focused_pane == FocusedPane::Tree
            && !self.ui_prefs.sidebar_hidden
            && self.worktree_panel.sidebar_view == SidebarView::Worktrees
    }

    pub(crate) fn selected_tree_thread_id_str(&self) -> Option<&str> {
        let idx = self.thread_store.tree.selected_index()?;
        if !self.thread_store.tree.nodes.is_empty() {
            match self.thread_store.tree.nodes.get(idx)? {
                crate::ui::tree::TreeNode::Thread(t) => Some(t.id.as_str()),
                crate::ui::tree::TreeNode::Anchor(a) => self
                    .thread_store
                    .threads
                    .iter()
                    .find(|t| t.id == a.thread_id)
                    .map(|t| t.id.as_str()),
                crate::ui::tree::TreeNode::Subagent {
                    parent_thread_id, ..
                }
                | crate::ui::tree::TreeNode::SubagentGroup {
                    parent_thread_id, ..
                } => self
                    .thread_store
                    .threads
                    .iter()
                    .find(|t| t.id == *parent_thread_id)
                    .map(|t| t.id.as_str()),
            }
        } else {
            let ordered = crate::ui::compute_ordered_thread_indices(
                &self.thread_store.threads,
                &self.thread_store.thread_meta,
            );
            let &(thread_idx, _) = ordered.get(idx)?;
            self.thread_store
                .threads
                .get(thread_idx)
                .map(|t| t.id.as_str())
        }
    }

    pub(crate) fn stage_override_preview_id(&self) -> Option<&str> {
        if self.interaction.focused_pane != FocusedPane::Tree
            || self.ui_prefs.sidebar_hidden
            || self.worktree_panel.sidebar_view != SidebarView::Grein
        {
            return None;
        }
        let sel_id = self.selected_tree_thread_id_str()?;
        if self.split.is_split() {
            (!self.split.is_pinned(sel_id)
                && self.split.active_stage.as_deref() != Some(sel_id)
                && !(self.split.active_stage.is_none() && self.is_group_thread(sel_id)))
            .then_some(sel_id)
        } else {
            (sel_id != self.thread_store.active_thread_id).then_some(sel_id)
        }
    }

    pub(crate) fn is_stage_preview_active(&self) -> bool {
        if self.is_worktree_diff_preview()
            || self.interaction.inspected_subagent.is_some()
            || self.interaction.trace_inspector.is_some()
            || self.interaction.race_scorecard.is_some()
            || self.interaction.snapshots_timeline.is_some()
        {
            return true;
        }
        if self.interaction.focused_pane != FocusedPane::Tree
            || self.ui_prefs.sidebar_hidden
            || self.worktree_panel.sidebar_view != SidebarView::Grein
        {
            return false;
        }
        self.selected_tree_thread_id_str().is_some_and(|sel_id| {
            !self.split.is_pinned(sel_id)
                && !(self.split.active_stage.is_none() && self.is_group_thread(sel_id))
        })
    }

    fn sync_stage_before_pin(&mut self) {
        if !self.split.is_split()
            && self.split.active_stage.is_none()
            && !self.thread_store.active_thread_id.is_empty()
            && self
                .thread_store
                .threads
                .iter()
                .any(|t| t.id == self.thread_store.active_thread_id)
        {
            self.split.active_stage = Some(self.thread_store.active_thread_id.clone());
        }
    }

    fn resolve_thread_for_split_cmd(&self, query: &str) -> Option<String> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(t) = self.thread_store.threads.iter().find(|t| t.id == trimmed) {
            return Some(t.id.clone());
        }
        let lower = trimmed.to_ascii_lowercase();
        self.thread_store
            .threads
            .iter()
            .find(|t| {
                t.title.eq_ignore_ascii_case(trimmed)
                    || t.custom_name
                        .as_deref()
                        .is_some_and(|n| n.eq_ignore_ascii_case(trimmed))
                    || self.display_title_for(&t.id, &t.title).to_ascii_lowercase() == lower
            })
            .map(|t| t.id.clone())
    }

    pub(super) fn handle_manage_pin_key(&mut self) {
        if self.guard_virtual_subagent_mutation() {
            return;
        }
        let (target_id, title) = self.selected_tree_thread_info();
        self.toggle_pin_or_open_picker(&target_id, &title);
    }

    pub fn toggle_pin_for_thread(&mut self, target_id: &str) {
        let fallback_title = self
            .thread_store
            .threads
            .iter()
            .find(|t| t.id == target_id)
            .map(|t| t.title.clone())
            .unwrap_or_else(|| target_id.to_string());
        self.toggle_pin_or_open_picker(target_id, &fallback_title);
    }

    pub(super) fn toggle_pin_or_open_picker(&mut self, target_id: &str, fallback_title: &str) {
        if target_id.is_empty() || !self.thread_store.threads.iter().any(|t| t.id == target_id) {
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
        if target_id.is_empty() || !self.thread_store.threads.iter().any(|t| t.id == target_id) {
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
            self.set_persistent_notice("Cannot pin more than 3 panes (unpin one with p or :unpin)");
            return;
        }
        self.sync_stage_before_pin();
        self.prepare_for_modal();
        let display_title = self.display_title_for(target_id, fallback_title);
        self.modals.active = Some(OverlayModal::PinSlotPicker(PinSlotPickerModal::for_split(
            &self.split,
            target_id.to_string(),
            display_title,
        )));
    }

    fn sync_focus_from_split_focused_pane(&mut self) {
        match self.split.focused_thread_id().map(str::to_string) {
            Some(focused_id) if focused_id != self.thread_store.active_thread_id => {
                if self.thread_store.threads.iter().any(|t| t.id == focused_id) {
                    self.switch_thread(focused_id);
                } else {
                    self.split
                        .align_focus_with_active(Some(&self.thread_store.active_thread_id));
                    self.sync_focus_for_active_thread();
                }
            }
            Some(_) => {
                self.sync_focus_for_active_thread();
            }
            None => {
                if self.interaction.focused_pane != FocusedPane::Tree {
                    self.focus_tree();
                }
            }
        }
    }

    pub(super) fn apply_pin_slot_option(
        &mut self,
        target_id: &str,
        display_title: &str,
        option: &PinSlotOption,
    ) {
        self.sync_stage_before_pin();
        match self.split.pin_with_option(target_id, option) {
            Ok(()) => {
                self.split.rendered_panes.clear();
                self.sync_focus_from_split_focused_pane();
                super::tree_order::rebuild_tree_nodes(self);
                self.maybe_request_pty_snapshot(target_id);
                self.maybe_queue_terminal_resize();
                self.set_positive_toast(format!("✓ Pinned {display_title} ({})", option.title));
            }
            Err(err) => {
                self.set_persistent_notice(format!("Cannot pin {display_title}: {err}"));
            }
        }
    }

    pub(super) fn unpin_thread(&mut self, target_id: &str) -> bool {
        let fallback_title = self
            .thread_store
            .threads
            .iter()
            .find(|t| t.id == target_id)
            .map(|t| t.title.as_str())
            .unwrap_or(target_id);
        let display_title = self.display_title_for(target_id, fallback_title);
        if self.split.unpin(target_id) {
            self.split.rendered_panes.clear();
            self.sync_focus_from_split_focused_pane();
            super::tree_order::rebuild_tree_nodes(self);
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
                self.modals.active = None;
                self.interaction.status_notice = Some("Pin cancelled".to_string());
            }
            KeyCode::Char('c' | 'C') if ctrl && !alt => {
                self.modals.active = None;
                self.interaction.status_notice = Some("Pin cancelled".to_string());
            }
            KeyCode::Char(c @ '1'..='4') if no_ctrl_alt && !shift => {
                let digit = (c as u8) - b'0';
                let selected = self
                    .modals
                    .pin_slot_picker()
                    .and_then(|modal| modal.option_for_digit(digit))
                    .cloned();
                if let Some(opt) = selected {
                    if let Some(OverlayModal::PinSlotPicker(modal)) = self.modals.active.take() {
                        self.apply_pin_slot_option(
                            &modal.target_thread_id,
                            &modal.target_title,
                            &opt,
                        );
                    }
                }
            }
            KeyCode::Enter if no_ctrl_alt => {
                if let Some(OverlayModal::PinSlotPicker(modal)) = self.modals.active.take() {
                    if let Some(opt) = modal.selected_option() {
                        self.apply_pin_slot_option(
                            &modal.target_thread_id,
                            &modal.target_title,
                            opt,
                        );
                    }
                }
            }
            KeyCode::Left | KeyCode::Char('h' | 'H') if no_ctrl_alt => {
                if let Some(modal) = self.modals.pin_slot_picker_mut() {
                    modal.move_left();
                }
            }
            KeyCode::Right | KeyCode::Char('l' | 'L') if no_ctrl_alt => {
                if let Some(modal) = self.modals.pin_slot_picker_mut() {
                    modal.move_right();
                }
            }
            KeyCode::Up | KeyCode::Char('k' | 'K') if no_ctrl_alt => {
                if let Some(modal) = self.modals.pin_slot_picker_mut() {
                    modal.move_up();
                }
            }
            KeyCode::Down | KeyCode::Char('j' | 'J') if no_ctrl_alt => {
                if let Some(modal) = self.modals.pin_slot_picker_mut() {
                    modal.move_down();
                }
            }
            KeyCode::Tab if no_ctrl_alt && !shift => {
                if let Some(modal) = self.modals.pin_slot_picker_mut() {
                    modal.cycle_next();
                }
            }
            KeyCode::BackTab | KeyCode::Tab if no_ctrl_alt && shift => {
                if let Some(modal) = self.modals.pin_slot_picker_mut() {
                    modal.cycle_prev();
                }
            }
            _ => {}
        }
    }

    pub(super) fn handle_manage_cycle_split_pane(&mut self) {
        if self.split.is_split() {
            self.cycle_split_focus(true);
        } else {
            self.exit_active_right_pane_overlay();
            if !self.active_is_group() {
                self.interaction.focused_pane = if self.active_is_terminal() {
                    FocusedPane::Terminal
                } else {
                    FocusedPane::Composer
                };
            }
        }
    }

    pub fn focus_split_slot(&mut self, slot: SlotId) -> bool {
        if slot.index() >= self.split.pane_count() {
            return false;
        }
        self.close_all_right_pane_previews();
        if let Some(tid) = self.split.thread_at_slot(slot.index()).map(str::to_string) {
            if !self.thread_store.threads.iter().any(|t| t.id == tid) {
                return false;
            }
            if !self.request_activate_thread(&tid, true) {
                return false;
            }
            self.split.focus_slot(slot);
            self.worktree_panel.sidebar_view = SidebarView::Grein;
            self.ui_prefs.sidebar_unhidden_by_manage = false;
            self.maybe_queue_terminal_resize();
        } else {
            self.split.focus_slot(slot);
            self.worktree_panel.sidebar_view = SidebarView::Grein;
            self.ui_prefs.sidebar_unhidden_by_manage = false;
            self.focus_tree();
            self.interaction.status_notice =
                Some("Active Stage is empty — select a thread in ᛇ Grein".to_string());
        }
        true
    }

    pub fn focus_split_direction(&mut self, dir: SplitDirection) -> bool {
        if !self.split.is_split() {
            return false;
        }
        let Some(target) = self.split.neighbor_slot(dir) else {
            return false;
        };
        self.focus_split_slot(target)
    }

    fn forward_split_action_to_pty(&mut self, action: BindableAction) {
        if self.interaction.focused_pane == FocusedPane::Terminal
            && !self.is_terminal_exited(&self.thread_store.active_thread_id)
        {
            if let Some(chord) = self.ui_prefs.keymap.chords_for(action).first().copied() {
                let app_cursor = self
                    .thread_store
                    .pty_screens
                    .get(&self.thread_store.active_thread_id)
                    .is_some_and(|s| s.application_cursor);
                let key = KeyEvent::new(chord.code, chord.modifiers);
                if let Some(bytes) = crate::vt_input::encode_key_event(key, app_cursor) {
                    if !bytes.is_empty() {
                        self.pending_actions.push_back(AppAction::PtyWrite {
                            thread_id: self.thread_store.active_thread_id.clone(),
                            bytes,
                        });
                    }
                }
            }
        }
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
        self.forward_split_action_to_pty(action);
    }

    fn split_resize_main_area(&self) -> Option<Rect> {
        self.split
            .split_main_area
            .filter(|area| area.width > 0 && area.height > 0)
            .or_else(|| {
                self.interaction
                    .last_frame_area
                    .filter(|area| area.width > 0 && area.height > 0)
                    .map(|area| {
                        crate::render::compute_app_layout(self, area, 0, true).transcript_area
                    })
            })
    }

    fn focused_is_right_col(&self, stage_preview_active: bool) -> bool {
        let eff = self.split.effective_layout(stage_preview_active);
        let focused = self.split.focused_pane;
        match eff {
            SplitLayout::Single => false,
            SplitLayout::TwoEqual => focused == SlotId::Slot2,
            SplitLayout::ThreeLeftOneRightTwo => {
                if self
                    .split
                    .is_four_grid_stage_demounted(stage_preview_active)
                {
                    matches!(focused, SlotId::Slot2 | SlotId::Slot4)
                } else {
                    matches!(focused, SlotId::Slot2 | SlotId::Slot3)
                }
            }
            SplitLayout::ThreeLeftTwoRightOne => {
                if self
                    .split
                    .is_four_grid_stage_demounted(stage_preview_active)
                {
                    matches!(focused, SlotId::Slot2 | SlotId::Slot4)
                } else {
                    focused == SlotId::Slot3
                }
            }
            SplitLayout::FourGrid => matches!(focused, SlotId::Slot2 | SlotId::Slot4),
        }
    }

    fn focused_column_is_left_for_row_resize(&self, stage_preview_active: bool) -> Option<bool> {
        let eff = self.split.effective_layout(stage_preview_active);
        let is_right = self.focused_is_right_col(stage_preview_active);
        match eff {
            SplitLayout::Single | SplitLayout::TwoEqual => None,
            SplitLayout::ThreeLeftOneRightTwo => is_right.then_some(false),
            SplitLayout::ThreeLeftTwoRightOne => (!is_right).then_some(true),
            SplitLayout::FourGrid => Some(!is_right),
        }
    }

    pub(super) fn execute_resize_pane_direction(
        &mut self,
        action: BindableAction,
        dir: SplitDirection,
    ) {
        if !self.split.is_split() {
            self.forward_split_action_to_pty(action);
            return;
        }
        const STEP_PERMILLE: u16 = 50;
        let main_area = self.split_resize_main_area();
        let total_w = main_area.map_or(0, |r| r.width);
        let total_h = main_area.map_or(0, |r| r.height);
        let stage_preview_active = self.is_stage_preview_active();
        let eff = self.split.effective_layout(stage_preview_active);

        let changed = match dir {
            SplitDirection::Left | SplitDirection::Right => {
                let cur = self.split.ratios.col_x;
                let raw = if dir == SplitDirection::Left {
                    cur.saturating_sub(STEP_PERMILLE)
                } else {
                    cur.saturating_add(STEP_PERMILLE)
                };
                let next = clamp_split_ratio(raw, total_w, MIN_SPLIT_PANE_WIDTH);
                if next != cur {
                    self.split.ratios.col_x = next;
                    true
                } else {
                    false
                }
            }
            SplitDirection::Up | SplitDirection::Down => {
                let Some(is_left) =
                    self.focused_column_is_left_for_row_resize(stage_preview_active)
                else {
                    return;
                };
                let (cur, neighbor) = if is_left {
                    (self.split.ratios.left_y, self.split.ratios.right_y)
                } else {
                    (self.split.ratios.right_y, self.split.ratios.left_y)
                };
                let raw = if dir == SplitDirection::Up {
                    cur.saturating_sub(STEP_PERMILLE)
                } else {
                    cur.saturating_add(STEP_PERMILLE)
                };
                let clamped = clamp_split_ratio(raw, total_h, MIN_SPLIT_PANE_HEIGHT);
                let next = if eff == SplitLayout::FourGrid && cur != neighbor {
                    let crossed_neighbor = (dir == SplitDirection::Up
                        && cur > neighbor
                        && clamped <= neighbor)
                        || (dir == SplitDirection::Down && cur < neighbor && clamped >= neighbor);
                    let moving_toward_neighbor = (dir == SplitDirection::Up && neighbor < cur)
                        || (dir == SplitDirection::Down && neighbor > cur);
                    if crossed_neighbor {
                        clamp_split_ratio(neighbor, total_h, MIN_SPLIT_PANE_HEIGHT)
                    } else if moving_toward_neighbor {
                        let snapped = snap_row_ratio_to_neighbor(clamped, neighbor, total_h);
                        clamp_split_ratio(snapped, total_h, MIN_SPLIT_PANE_HEIGHT)
                    } else {
                        clamped
                    }
                } else {
                    clamped
                };
                if next != cur {
                    if is_left {
                        self.split.ratios.left_y = next;
                    } else {
                        self.split.ratios.right_y = next;
                    }
                    true
                } else {
                    false
                }
            }
        };

        if changed {
            self.maybe_queue_terminal_resize();
        }
    }

    pub(super) fn reset_split_ratios(&mut self) {
        self.split.ratios.reset();
        self.maybe_queue_terminal_resize();
        if self.split.is_split() {
            self.set_positive_toast("Reset split pane sizes to 50/50");
        }
    }

    pub(super) fn execute_reset_pane_sizes(&mut self, action: BindableAction) {
        if !self.split.is_split() {
            self.forward_split_action_to_pty(action);
            return;
        }
        self.reset_split_ratios();
    }

    pub fn cycle_split_focus(&mut self, forward: bool) {
        if !self.split.is_split() {
            self.exit_active_right_pane_overlay();
            if self.interaction.focused_pane == FocusedPane::Tree && !self.active_is_group() {
                self.interaction.focused_pane = if self.active_is_terminal() {
                    FocusedPane::Terminal
                } else {
                    FocusedPane::Composer
                };
            }
            return;
        }
        let target = if forward {
            self.split.next_focus_slot()
        } else {
            self.split.prev_focus_slot()
        };
        let _ = self.focus_split_slot(target);
    }

    pub(super) fn execute_pin_command(&mut self, rest: &str, from_palette: bool) {
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        let default_target = if from_palette {
            self.selected_or_active_thread_id()
        } else {
            self.thread_store.active_thread_id.clone()
        };

        let (target_id, slot_digit): (String, Option<u8>) = match tokens.as_slice() {
            [] => {
                if from_palette && self.guard_virtual_subagent_mutation() {
                    return;
                }
                (default_target, None)
            }
            [single] => {
                if let Ok(digit) = single.parse::<u8>() {
                    if (1..=4).contains(&digit) {
                        if from_palette && self.guard_virtual_subagent_mutation() {
                            return;
                        }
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
            .thread_store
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
                self.apply_pin_slot_option(&target_id, &display_title, opt);
            } else {
                self.set_persistent_notice(format!(
                    "Slot {digit} is not available for current layout"
                ));
            }
        } else {
            self.open_pin_slot_picker_for_thread(&target_id, &fallback_title);
        }
    }

    pub(super) fn execute_unpin_command(&mut self, rest: &str, from_palette: bool) {
        let trimmed = rest.trim();
        let target_id = if trimmed.is_empty() {
            if from_palette {
                if self.guard_virtual_subagent_mutation() {
                    return;
                }
                self.selected_or_active_thread_id()
            } else {
                self.thread_store.active_thread_id.clone()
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
        let fallback = (!self.thread_store.active_thread_id.is_empty())
            .then_some(self.thread_store.active_thread_id.as_str());
        let removed = self.split.unpin_all(fallback);
        if removed == 0 {
            self.interaction.status_notice = Some("No panes are pinned".to_string());
        } else {
            self.split.rendered_panes.clear();
            self.sync_focus_from_split_focused_pane();
            super::tree_order::rebuild_tree_nodes(self);
            self.maybe_queue_terminal_resize();
            self.set_positive_toast(format!("✓ Unpinned all ({removed}) pane(s)"));
        }
    }

    fn parse_resize_permille(token: &str) -> Option<u16> {
        let cleaned = token.strip_suffix('%').unwrap_or(token);
        let pct = cleaned.parse::<u16>().ok()?;
        (10..=90).contains(&pct).then_some(pct * 10)
    }

    fn format_ratio_pct(permille: u16) -> u16 {
        (permille + 5) / 10
    }

    pub(super) fn execute_resize_command(&mut self, rest: &str) {
        const RESIZE_USAGE: &str = "Usage: /:resize [reset|align|<10..90>|col|left|right <10..90>]";
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        let main_area = self.split_resize_main_area();
        let total_w = main_area.map_or(0, |r| r.width);
        let total_h = main_area.map_or(0, |r| r.height);

        match tokens.as_slice() {
            [] => {
                let r = self.split.ratios;
                self.interaction.status_notice = Some(format!(
                    "Split ratios: col {}%, left {}%, right {}%",
                    Self::format_ratio_pct(r.col_x),
                    Self::format_ratio_pct(r.left_y),
                    Self::format_ratio_pct(r.right_y),
                ));
            }
            [single] if single.eq_ignore_ascii_case("reset") => {
                self.reset_split_ratios();
                if !self.split.is_split() {
                    self.set_positive_toast("Reset split pane sizes to 50/50");
                }
            }
            [single] if single.eq_ignore_ascii_case("align") => {
                let stage_preview_active = self.is_stage_preview_active();
                let target = if self.focused_is_right_col(stage_preview_active) {
                    self.split.ratios.right_y
                } else {
                    self.split.ratios.left_y
                };
                let clamped = clamp_split_ratio(target, total_h, MIN_SPLIT_PANE_HEIGHT);
                self.split.ratios.left_y = clamped;
                self.split.ratios.right_y = clamped;
                self.maybe_queue_terminal_resize();
                self.set_positive_toast(format!(
                    "Aligned split rows to {}%",
                    Self::format_ratio_pct(clamped)
                ));
            }
            [single] => {
                let Some(permille) = Self::parse_resize_permille(single) else {
                    self.set_persistent_notice(RESIZE_USAGE);
                    return;
                };
                let clamped = clamp_split_ratio(permille, total_w, MIN_SPLIT_PANE_WIDTH);
                self.split.ratios.col_x = clamped;
                self.maybe_queue_terminal_resize();
                self.set_positive_toast(format!("Split col: {}%", Self::format_ratio_pct(clamped)));
            }
            [axis, val] => {
                let Some(permille) = Self::parse_resize_permille(val) else {
                    self.set_persistent_notice(RESIZE_USAGE);
                    return;
                };
                let (label, clamped) = match axis.to_ascii_lowercase().as_str() {
                    "col" => {
                        let c = clamp_split_ratio(permille, total_w, MIN_SPLIT_PANE_WIDTH);
                        self.split.ratios.col_x = c;
                        ("col", c)
                    }
                    "left" => {
                        let c = clamp_split_ratio(permille, total_h, MIN_SPLIT_PANE_HEIGHT);
                        self.split.ratios.left_y = c;
                        ("left", c)
                    }
                    "right" => {
                        let c = clamp_split_ratio(permille, total_h, MIN_SPLIT_PANE_HEIGHT);
                        self.split.ratios.right_y = c;
                        ("right", c)
                    }
                    _ => {
                        self.set_persistent_notice(RESIZE_USAGE);
                        return;
                    }
                };
                self.maybe_queue_terminal_resize();
                self.set_positive_toast(format!(
                    "Split {label}: {}%",
                    Self::format_ratio_pct(clamped)
                ));
            }
            _ => {
                self.set_persistent_notice(RESIZE_USAGE);
            }
        }
    }
}
